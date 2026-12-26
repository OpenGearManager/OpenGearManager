// SPDX-License-Identifier: MIT
//! `ogm-web`: the UI in a browser. See the library's documentation.

use std::io::{self, IsTerminal as _, Read as _};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand};
use ogm_platform::{Endpoint, Paths, Scope, Uses};
use ogm_web::{
    MAX_BYTES, Options, PasswordFile, ProxySecret, PublicUrl, Site, Timeouts, check_listen, serve,
};

const HELP: &str = "\
A logged-in browser can do everything you can do in the app, and actions run commands: whoever \
has the password has a shell as the user the daemon runs as. Set one first:

  ogm-web set-password

There is no TLS here. To use it from another device, either open a tunnel there and go to \
http://localhost:7890/ :

  ssh -L 7890:127.0.0.1:7890 <this machine>

or put a reverse proxy with TLS on this machine, such as Caddy, which must prove with a secret \
that it is the proxy (every local user can connect from its address):

  ogm-web proxy-secret                # prints it
  ogm-web --public-url https://ogm.example.com --trusted-proxy 127.0.0.1

  ogm.example.com {
      reverse_proxy 127.0.0.1:7890 {
          header_up X-Ogm-Proxy-Secret <the secret>
      }
  }

The proxy must also set X-Forwarded-Proto and X-Forwarded-For itself and pass Host on, as Caddy \
does. docs/GUI.md has an example for nginx.";

#[derive(Parser)]
#[command(
    version,
    about = "OpenGearManager in a browser",
    after_long_help = HELP,
    args_conflicts_with_subcommands = true
)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    /// Folder with the browser build of the UI. Default: where packages install it,
    /// `../share/opengearmanager/web` from this program's folder.
    #[arg(long, value_name = "FOLDER")]
    files: Option<PathBuf>,
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:7890")]
    listen: SocketAddr,
    /// Allow --listen with an address that is not loopback, for a reverse proxy on another
    /// machine. Traffic to the proxy is not encrypted, so only on a network you trust. Needs
    /// a password, --public-url and --trusted-proxy.
    #[arg(long)]
    allow_remote: bool,
    /// The address of the UI behind a reverse proxy, such as https://ogm.example.com. Can be
    /// given more than once.
    #[arg(long, value_name = "URL", requires = "trusted_proxy")]
    public_url: Vec<PublicUrl>,
    /// The address the reverse proxy connects from. Its X-Forwarded-For and X-Forwarded-Proto
    /// are believed if it also sends the secret of `ogm-web proxy-secret`. Can be given more
    /// than once.
    #[arg(long, value_name = "IP", requires = "public_url")]
    trusted_proxy: Vec<IpAddr>,
    /// Log browsers out this long after they logged in.
    #[arg(
        long,
        value_name = "MINUTES",
        default_value_t = 12 * 60,
        value_parser = clap::value_parser!(u64).range(1..=30 * 24 * 60)
    )]
    session_minutes: u64,
    /// The daemon's endpoint: socket path or `pipe:<name>`.
    #[arg(long)]
    socket: Option<String>,
    /// The file with the password's hash, if not `web-password` in the configuration folder.
    #[arg(long, value_name = "FILE")]
    password_file: Option<PathBuf>,
    /// The file with the reverse proxy's secret, if not `web-proxy-secret` in the
    /// configuration folder.
    #[arg(long, value_name = "FILE")]
    proxy_secret_file: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Command {
    /// Set or change the password browsers log in with, and log all of them out.
    ///
    /// Asks for it, or reads it from standard input if that is not a terminal. It is kept as
    /// an Argon2id hash in a file only you can read; delete the file to let nobody log in.
    SetPassword {
        /// The file, if not `web-password` in the configuration folder.
        #[arg(long, value_name = "FILE")]
        password_file: Option<PathBuf>,
    },
    /// Print the secret that the reverse proxy sends in the header X-Ogm-Proxy-Secret, after
    /// making one if there is none. Restart ogm-web after making one.
    ProxySecret {
        /// Make another one; the old one is worth nothing then.
        #[arg(long)]
        new: bool,
        /// The file, if not `web-proxy-secret` in the configuration folder.
        #[arg(long, value_name = "FILE")]
        proxy_secret_file: Option<PathBuf>,
    },
}

/// Of the user this runs as, also where the daemon is the system's: that folder may be
/// readable by everyone.
fn file(path: Option<PathBuf>, name: &str) -> io::Result<PathBuf> {
    match path {
        Some(path) => Ok(path),
        None => {
            let paths = Paths::new(Scope::User)?;
            // Also from before the rename. The daemon does the same, if it starts first.
            let report = ogm_platform::migrate(Scope::User, &paths, Uses::Config)?;
            for line in report.moved.iter().chain(&report.warnings) {
                eprintln!("ogm-web: {line}");
            }
            Ok(paths.config_dir.join(name))
        }
    }
}

/// The browser build a package installed beside the program in `exe_dir`.
fn packaged_files(exe_dir: &Path) -> io::Result<PathBuf> {
    let files = exe_dir.join("../share/opengearmanager/web");
    if files.join("index.html").is_file() {
        return files.canonicalize();
    }
    let problem = format!(
        "there is no browser build in {}. Name its folder with --files; \
         ui-native/scripts/build-web.sh makes it",
        files.display()
    );
    Err(io::Error::new(io::ErrorKind::NotFound, problem))
}

fn password_file(path: Option<PathBuf>) -> io::Result<PasswordFile> {
    Ok(PasswordFile::new(file(path, "web-password")?))
}

fn proxy_secret(path: &Path, new: bool) -> io::Result<()> {
    let secret = match ProxySecret::read(path)? {
        Some(secret) if !new => secret,
        _ => ProxySecret::create(path)?,
    };
    println!("{}", secret.expose());
    eprintln!("For the proxy's configuration, which only the proxy should be able to read.");
    Ok(())
}

/// Connections, the files they fetch and the daemon take up to about 600 open files, and some
/// systems start programs with fewer.
#[cfg(unix)]
fn allow_open_files() {
    use rustix::process::{Resource, getrlimit, setrlimit};
    const WANTED: u64 = 4096;
    let mut limit = getrlimit(Resource::Nofile);
    if limit.current.is_some_and(|now| now < WANTED) {
        limit.current = Some(limit.maximum.map_or(WANTED, |most| most.min(WANTED)));
        if let Err(e) = setrlimit(Resource::Nofile, limit) {
            tracing::warn!("cannot raise the limit of open files: {e}");
        }
    }
}

#[cfg(not(unix))]
fn allow_open_files() {}

fn set_password(file: &PasswordFile) -> io::Result<()> {
    let password = if io::stdin().is_terminal() {
        let password = rpassword::prompt_password("New password: ")?;
        if rpassword::prompt_password("Again: ")? != password {
            let problem = "the passwords are not the same";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, problem));
        }
        password
    } else {
        let mut text = String::new();
        // One more line end and byte than allowed, so that a longer one is refused.
        let most = MAX_BYTES as u64 + 3;
        io::stdin().take(most).read_to_string(&mut text)?;
        let line = text.strip_suffix('\n').unwrap_or(&text);
        line.strip_suffix('\r').unwrap_or(line).to_owned()
    };
    file.set(&password)?;
    eprintln!("The password is set: {}", file.path().display());
    Ok(())
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run(Args::parse()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ogm-web: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> io::Result<()> {
    match args.command {
        Some(Command::SetPassword {
            password_file: path,
        }) => {
            return set_password(&password_file(path)?);
        }
        Some(Command::ProxySecret {
            new,
            proxy_secret_file: path,
        }) => return proxy_secret(&file(path, "web-proxy-secret")?, new),
        None => {}
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let endpoint = match &args.socket {
        Some(s) => Endpoint::parse(s),
        None => {
            let scope = Scope::default_daemon();
            Endpoint::default_for(scope, &Paths::new(scope)?)
        }
    };
    let files = match args.files {
        Some(files) => files,
        None => {
            let exe = std::env::current_exe()?;
            packaged_files(exe.parent().unwrap_or(Path::new("")))?
        }
    };
    allow_open_files();
    let secret = if args.trusted_proxy.is_empty() {
        None
    } else {
        ProxySecret::read(&file(args.proxy_secret_file, "web-proxy-secret")?)?
    };
    let opts = Options {
        endpoint,
        files,
        password: password_file(args.password_file)?,
        session: Duration::from_secs(args.session_minutes * 60),
        site: Site {
            public: args.public_url,
            proxies: args.trusted_proxy,
            secret,
        },
        allow_remote: args.allow_remote,
        timeouts: Timeouts::default(),
    };
    check_listen(args.listen, &opts)?;
    let listener = tokio::net::TcpListener::bind(args.listen).await?;
    let addr = listener.local_addr()?;
    if addr.ip().is_loopback() {
        tracing::info!(daemon = %opts.endpoint, "open http://{addr}/");
    } else {
        tracing::info!(daemon = %opts.endpoint, "listening on {addr}");
        tracing::warn!(
            "listening on the network without TLS: only the reverse proxy may connect, and what \
             it sends here, passwords included, is not encrypted on the way"
        );
    }
    tokio::select! {
        result = serve(listener, opts) => result,
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;

    use super::*;

    #[test]
    fn arguments() {
        Args::command().debug_assert();
        let parse = |line: &str| Args::try_parse_from(line.split(' '));
        assert!(parse("ogm-web").is_ok());
        assert!(parse("ogm-web --files dist").is_ok());
        assert!(parse("ogm-web set-password").is_ok());
        assert!(parse("ogm-web proxy-secret --new").is_ok());
        let proxy = "ogm-web --files dist --public-url https://a.example";
        assert!(parse(&format!("{proxy} --trusted-proxy 127.0.0.1")).is_ok());
        for bad in [
            proxy,
            "ogm-web --files dist --trusted-proxy 127.0.0.1",
            "ogm-web --files dist --public-url http://a.example --trusted-proxy 127.0.0.1",
            "ogm-web --files dist --session-minutes 0",
            // It would be in the shell's history and the list of processes.
            "ogm-web set-password secret",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn finds_what_a_package_installed() {
        let root = std::env::temp_dir().join(format!("ogm-web-files-{}", std::process::id()));
        let (bin, web) = (root.join("bin"), root.join("share/opengearmanager/web"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&web).unwrap();
        let missing = packaged_files(&bin).unwrap_err().to_string();
        assert!(missing.contains("--files"), "{missing}");
        std::fs::write(web.join("index.html"), "").unwrap();
        let found = packaged_files(&bin).unwrap();
        assert_eq!(found, web.canonicalize().unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }
}

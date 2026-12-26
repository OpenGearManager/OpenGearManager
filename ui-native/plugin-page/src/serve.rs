// SPDX-License-Identifier: MIT
//! What a page may load: the files of its folder, over the scheme [`SCHEME`]. Its HTML files
//! get the plugin's script that connects them.

use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

use wry::http::Response;

pub const SCHEME: &str = "ogmweb";

pub struct Pages {
    root: PathBuf,
    bootstrap: String,
}

impl Pages {
    pub fn new(root: &Path, bootstrap: &str) -> Result<Self, String> {
        let error = |e| format!("cannot open the plugin's folder {}: {e}", root.display());
        Ok(Self {
            root: root.canonicalize().map_err(error)?,
            // A `</script>` in the settings must not end the script.
            bootstrap: format!("<script>{}</script>", bootstrap.replace("</", "<\\/")),
        })
    }

    /// The file at the path of a request, if it is in the folder; links do not lead out of it.
    fn file(&self, path: &str) -> Option<PathBuf> {
        let path = percent_decode(path);
        let path = Path::new(path.trim_start_matches('/'));
        if !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return None;
        }
        let file = self.root.join(path).canonicalize().ok()?;
        (file.starts_with(&self.root) && file.is_file()).then_some(file)
    }

    /// Whether the folder has this page.
    pub fn has(&self, entry: &str) -> bool {
        self.file(without_query(entry)).is_some()
    }

    pub fn answer(&self, path: &str) -> Response<Cow<'static, [u8]>> {
        let read = |file: PathBuf| Some((mime(&file), std::fs::read(&file).ok()?));
        let (status, mime, body) = match self.file(path).and_then(read) {
            Some((mime, body)) if mime.starts_with("text/html") => {
                (200, mime, self.with_bootstrap(&body))
            }
            Some((mime, body)) => (200, mime, body),
            None => (404, "text/plain", b"not found".to_vec()),
        };
        Response::builder()
            .status(status)
            .header("Content-Type", mime)
            .header("Cache-Control", "no-store")
            .header("X-Content-Type-Options", "nosniff")
            .body(body.into())
            .unwrap_or_default()
    }

    fn with_bootstrap(&self, html: &[u8]) -> Vec<u8> {
        let mut html = String::from_utf8_lossy(html).into_owned();
        let end = html.rfind("</body>").unwrap_or(html.len());
        html.insert_str(end, &self.bootstrap);
        html.into_bytes()
    }
}

/// The address of a page of the folder.
pub fn address(entry: &str) -> String {
    let mut url = format!("{SCHEME}://localhost/");
    for b in entry.trim_start_matches('/').bytes() {
        // A manifest may write its paths as Windows does.
        match b {
            b'\\' => url.push('/'),
            b if b.is_ascii_graphic() && !b"\"<>`{}|^".contains(&b) => url.push(b.into()),
            b => url.push_str(&format!("%{b:02X}")),
        }
    }
    url
}

fn without_query(entry: &str) -> &str {
    entry.split(['?', '#']).next().unwrap_or_default()
}

fn percent_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        let hex = (tail.get(..2).filter(|_| b == b'%'))
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(hex.unwrap_or(b));
        rest = if hex.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn mime(path: &Path) -> &'static str {
    let extension = path.extension().and_then(|e| e.to_str());
    match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plugin's folder with a file beside it.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let base = std::env::temp_dir().join(format!("ogm-page-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(base.join("plugin/ui")).unwrap();
            let write = |path: &str, text: &str| std::fs::write(base.join(path), text).unwrap();
            write("secret.txt", "secret");
            write("plugin/ui/key page.html", "<body><p>Hi</p></body></html>");
            write("plugin/ui/part.htm", "<p>Hi</p>");
            write("plugin/ui/app.js", "let a = '</body>';");
            Self(base)
        }

        fn pages(&self) -> Pages {
            Pages::new(&self.0.join("plugin"), "go('</script>')").unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn get(pages: &Pages, path: &str) -> (u16, String, String) {
        let r = pages.answer(path);
        let mime = r.headers()["Content-Type"].to_str().unwrap().to_owned();
        let body = String::from_utf8(r.body().to_vec()).unwrap();
        (r.status().as_u16(), mime, body)
    }

    #[test]
    fn html_gets_the_script() {
        let folder = Folder::new("html");
        let pages = folder.pages();
        let script = r"<script>go('<\/script>')</script>";
        let (status, mime, body) = get(&pages, "/ui/key%20page.html");
        assert_eq!((status, mime.as_str()), (200, "text/html; charset=utf-8"));
        assert_eq!(body, format!("<body><p>Hi</p>{script}</body></html>"));
        assert_eq!(get(&pages, "/ui/part.htm").2, format!("<p>Hi</p>{script}"));
        let js = (
            200,
            "text/javascript; charset=utf-8".to_owned(),
            "let a = '</body>';".to_owned(),
        );
        assert_eq!(get(&pages, "/ui/app.js"), js);
    }

    #[test]
    fn nothing_outside_the_folder() {
        let folder = Folder::new("outside");
        let pages = folder.pages();
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder.0.join("secret.txt"), folder.0.join("plugin/l")).unwrap();
        let secret = folder.0.join("secret.txt").display().to_string();
        for path in [
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "/ui/..%2f..%2fsecret.txt",
            "/l",
            "/ui",
            "/",
            "/no.html",
            &secret,
            &format!("//{secret}"),
        ] {
            assert_eq!(get(&pages, path).0, 404, "{path}");
        }
    }

    #[test]
    fn addresses() {
        let folder = Folder::new("address");
        let pages = folder.pages();
        assert_eq!(
            address("/ui\\key page.html"),
            "ogmweb://localhost/ui/key%20page.html"
        );
        assert_eq!(address("é.html?a=1"), "ogmweb://localhost/%C3%A9.html?a=1");
        assert!(pages.has("ui/key page.html?a=1"));
        assert!(!pages.has("../secret.txt"));
    }
}

// SPDX-License-Identifier: MIT
// A file of its own, as ogm-web's Content-Security-Policy allows no scripts in the page.

// Firefox can report `devicePixelContentBoxSize` in CSS pixels under display scaling
// or page zoom. GPUI's web platform trusts it, and then clicks land beside what is
// drawn (longbridge/gpui-kit#3950). Use it only when it agrees with the CSS size.
const proto = window.ResizeObserverEntry?.prototype;
const size = proto && Object.getOwnPropertyDescriptor(proto, "devicePixelContentBoxSize");
if (size?.get) {
  Object.defineProperty(proto, "devicePixelContentBoxSize", {
    ...size,
    get() {
      const reported = size.get.call(this);
      const inlineSize = Math.round(this.contentRect.width * devicePixelRatio);
      const blockSize = Math.round(this.contentRect.height * devicePixelRatio);
      const r = reported?.[0];
      const agrees =
        r && Math.abs(r.inlineSize - inlineSize) <= 1 && Math.abs(r.blockSize - blockSize) <= 1;
      return agrees ? reported : [{ inlineSize, blockSize }];
    },
  });
}

// The app talks to ogm-web, which wants a login first; made-up devices need neither.
const mock = location.search.slice(1).split("&").includes("mock");
const RETRY_MS = 5000;

const $ = (id) => document.getElementById(id);
const status = $("status");
const login = $("login");
const form = login.querySelector("form");
const button = form.querySelector("button");
const password = $("password");

let started = false;
let hadSession = false;
let checking;
// The last call of `check`; the answers of earlier ones are out of date.
let checks = 0;
// The app waits for a login.
let asked = false;
// What had the keyboard before the form was shown.
let focused = null;

async function startApp() {
  started = true;
  status.textContent = "Loading…";
  try {
    const { default: init } = await import("./ogm-ui.js");
    await init();
    status.remove();
  } catch (e) {
    console.error(e);
    status.textContent = `OpenGearManager could not start: ${e.message ?? e}`;
  }
}

// Behind the form nothing can be clicked, typed into or read out.
function cover(covered) {
  for (const other of document.body.children) {
    if (other !== login) other.inert = covered;
  }
}

function showLogin(state) {
  const canLogIn = state !== "no_password";
  $("login-text").textContent = !canLogIn
    ? "No password is set on the server, so nobody can log in. Set one there, as the user that " +
      "runs ogm-web. This page goes on when it is set."
    : hadSession
      ? "Your session ended. Log in again to go on."
      : "Log in with the password that was set on the server.";
  $("login-command").hidden = canLogIn;
  const appears = login.hidden || $("login-fields").hidden;
  if (login.hidden) focused = document.activeElement;
  $("login-fields").hidden = !canLogIn;
  login.hidden = false;
  cover(true);
  if (appears && canLogIn) password.focus();
}

function goOn() {
  clearTimeout(checking);
  checks += 1;
  asked = false;
  hadSession = true;
  password.value = "";
  $("login-error").textContent = "";
  login.hidden = true;
  cover(false);
  if (started) {
    focused?.focus?.();
    window.dispatchEvent(new Event("ogm:logged-in"));
  } else {
    startApp();
  }
}

// Asks for a login if there is no session, and looks again later: another tab may log in, or
// the password be set.
async function check() {
  clearTimeout(checking);
  const current = (checks += 1);
  try {
    const response = await fetch("/api/session");
    if (!response.ok) throw new Error(await response.text());
    const { state } = await response.json();
    if (current !== checks) return;
    if (state === "logged_in") {
      if (!started || asked) goOn();
      return;
    }
    showLogin(state);
  } catch (e) {
    if (current !== checks) return;
    if (login.hidden) status.textContent = `Cannot reach the server (${e.message}). Trying again…`;
  }
  checking = setTimeout(check, RETRY_MS);
}

async function logIn() {
  const response = await fetch("/api/login", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ password: password.value }),
  });
  if (response.ok) return null;
  const { error, seconds } = await response.json().catch(() => ({}));
  switch (error) {
    case "wrong_password":
      return "That is not the password.";
    case "wait":
      return `Too many attempts. Wait ${seconds} ${seconds === 1 ? "second" : "seconds"}.`;
    case "no_password":
      return "No password is set on the server.";
    default:
      return `The server gave an unexpected answer (${response.status}).`;
  }
}

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  if (button.disabled) return;
  button.disabled = true;
  $("login-error").textContent = "";
  const problem = await logIn().catch(() => "Cannot reach the server.");
  button.disabled = false;
  if (problem === null) {
    if (!started || asked) goOn();
  } else {
    $("login-error").textContent = problem;
    password.select();
  }
});

// The app found out that its session ended.
window.addEventListener("ogm:log-in", () => {
  asked = true;
  check();
});

if (mock) startApp();
else check();

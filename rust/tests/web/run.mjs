// The browser proof of the support crate's `remote-web` transport: the front in `front/` (the
// example library's generated models on a `RemoteStore` over the browser's WebSocket) is built
// for wasm32, loaded in a real headless browser and run against the example's data API server
// (`examples/library/app`, on PostgreSQL). It opens the WebSocket with subprotocols (the token
// among them), runs a query, an insert and two refusals, sends a request over the limit and reads
// the close code, and opens a store on a socket the page made itself.
//
// Needs: Node 20+, Rust with the target wasm32-unknown-unknown, a browser (Google Chrome by
// default; BROWSER_CHANNEL=msedge|chromium, or BROWSER_PATH=/path/to/a/chromium), and the
// example's database, migrated and filled as `examples/library/README.md` says:
//
//   cd rust/tests/web && npm install          # playwright-core only: no browser is downloaded
//   DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5444/library_example node run.mjs
//
// The `wasm-bindgen` command of the release the front is locked to is installed on the first
// run into `.tools/` here (`cargo install --root`), nowhere else. Exit code 0: every line as
// expected.

import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, readFileSync } from "node:fs";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../..");
const target = join(repo, "target", "web");
const WASM_BINDGEN = "0.2.130"; // `wasm-bindgen` in front/Cargo.toml

const EXPECTED = `selected: Some("library.v1")
RemoteStore: connected as Stanisław Lem
Books under 20.00, newest first: The Dispossessed, A Wizard of Earthsea, Solaris
Created: The Cyberiad | 14.50
Moving it to Ursula K. Le Guin: refused (library.Book: not allowed)
Deleting an author: refused (library.Author: not allowed)
Deleted: 1 row
closed with: None
3 MB in one request: Some(Unavailable("the server closed the connection"))
closed with: Some(1009) Some("message too large")
A wrong token: Some("the WebSocket failed")
No token: Some("the WebSocket failed")
from a socket of the page: Some("library.v1")
Books now: 4`;

function sh(command, args, options = {}) {
  const done = spawnSync(command, args, { stdio: "inherit", ...options });
  if (done.status !== 0) {
    throw new Error(`${command} ${args.join(" ")} failed`);
  }
}

function build() {
  const bindgen = join(here, ".tools", "bin", "wasm-bindgen");
  const version = existsSync(bindgen) ? spawnSync(bindgen, ["--version"], { encoding: "utf8" }).stdout : "";
  if (!version.includes(WASM_BINDGEN)) {
    sh("cargo", ["install", "--root", join(here, ".tools"), "--locked", "--version", WASM_BINDGEN, "wasm-bindgen-cli"]);
  }
  const env = { ...process.env, CARGO_TARGET_DIR: target };
  sh("cargo", ["build", "--locked", "--target", "wasm32-unknown-unknown"], { cwd: join(here, "front"), env });
  sh(bindgen, ["--target", "web", "--no-typescript", "--out-dir", join(here, "pkg"),
    join(target, "wasm32-unknown-unknown", "debug", "bridge_web_front.wasm")]);
  sh("cargo", ["build", "--locked", "--features", "remote", "--bin", "server"],
    { cwd: join(repo, "examples", "library", "app"), env });
  return join(target, "debug", "server");
}

/// The example's server on a free port: the process and its WebSocket URL.
function serve(binary) {
  const server = spawn(binary, ["127.0.0.1:0"], { env: process.env, stdio: ["ignore", "pipe", "inherit"] });
  return new Promise((done, failed) => {
    let printed = "";
    server.stdout.on("data", (chunk) => {
      printed += chunk;
      const found = printed.match(/Serving the library on (ws:\/\/\S+)/);
      if (found) done({ server, url: found[1] });
    });
    server.on("exit", (code) => failed(new Error(`the example's server ended (${code}): ${printed}`)));
  });
}

/// This directory over HTTP on a free port (a page loads a WebAssembly module only over HTTP).
function pages() {
  const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
  const http = createServer((request, response) => {
    const path = join(here, request.url === "/" ? "index.html" : request.url.split("?")[0]);
    if (!path.startsWith(here) || !existsSync(path)) {
      response.writeHead(404).end();
      return;
    }
    response.writeHead(200, { "content-type": types[extname(path)] ?? "application/octet-stream" });
    response.end(readFileSync(path));
  });
  return new Promise((done) => http.listen(0, "127.0.0.1", () => done(http)));
}

async function main() {
  if (!process.env.DATABASE_URL) {
    throw new Error("set DATABASE_URL to the example's database (examples/library/README.md)");
  }
  const { chromium } = await import("playwright-core");
  const binary = build();
  const { server, url } = await serve(binary);
  const http = await pages();
  const launch = process.env.BROWSER_PATH
    ? { executablePath: process.env.BROWSER_PATH }
    : { channel: process.env.BROWSER_CHANNEL ?? "chrome" };
  const browser = await chromium.launch({ headless: true, ...launch });
  try {
    const page = await browser.newPage();
    const said = [];
    page.on("console", (message) => said.push(`console: ${message.text()}`));
    page.on("pageerror", (error) => said.push(`page error: ${error.message}`));
    await page.goto(`http://127.0.0.1:${http.address().port}/`);
    const found = await page.evaluate(async (url) => (await window.bridge)(url), url);
    console.log(`${browser.browserType().name()} ${browser.version()}, against ${url}\n`);
    console.log(found);
    if (found !== EXPECTED) {
      console.error(`\nNOT AS EXPECTED:\n${EXPECTED}\n\n${said.join("\n")}`);
      process.exitCode = 1;
    } else {
      console.log("\nremote-web in a browser: every line as expected");
    }
  } finally {
    await browser.close();
    http.close();
    server.kill("SIGTERM");
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});

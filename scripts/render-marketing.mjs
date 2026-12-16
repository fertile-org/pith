#!/usr/bin/env node
// Renders the README product tour from the real Svelte app.
//
// Coppice renders a Remotion composition (website/remotion/render-marketing.mjs)
// and ffmpeg writes static/marketing.gif. Pith has no marketing site, so this
// script boots app/ with Vite, substitutes a Tauri shim for the desktop shell,
// screenshots the running UI with Chrome, and ffmpeg writes the same outputs:
//
//   static/marketing.gif
//   website/public/home/ask.png
//   website/public/home/changes.png
//
// The shim answers the same commands the Rust shell does, with wording taken
// from the core (see scripts/readme/tauri-shim.js). It does not draw a second UI.
//
//   node scripts/render-marketing.mjs
//
// Requires app/node_modules (npm ci in app/), google-chrome, and ffmpeg.

import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "..");
const outDir = mkdtempSync(path.join(tmpdir(), "pith-readme-"));
const chromeDir = path.join(outDir, "chrome");
const appUrl = "http://127.0.0.1:1420/";

const WIDTH = 1280;
const HEIGHT = 800;
const CAPTURE_W = 640;
const CAPTURE_H = 280;

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

const shimLink = path.join(repo, "scripts/node_modules");

function ensureShimResolution() {
  try {
    symlinkSync(path.join(repo, "app/node_modules"), shimLink, "dir");
  } catch (err) {
    if (err.code !== "EEXIST") throw err;
  }
}

function removeShimLink() {
  try {
    unlinkSync(shimLink);
  } catch (err) {
    if (err.code !== "ENOENT") throw err;
  }
}

function startVite() {
  const vite = path.join(repo, "app/node_modules/vite/bin/vite.js");
  const child = spawn(process.execPath, [vite, "--config", path.join(repo, "scripts/readme/vite.config.mjs")], {
    cwd: repo,
    stdio: ["ignore", "pipe", "pipe"],
  });
  let log = "";
  const onData = (buf) => {
    log += buf.toString();
    if (log.length > 20000) log = log.slice(-12000);
  };
  child.stdout.on("data", onData);
  child.stderr.on("data", onData);
  child.log = () => log;
  return child;
}

async function waitForVite(child) {
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    if (child.exitCode != null) {
      throw new Error(`vite exited ${child.exitCode}\n${child.log()}`);
    }
    try {
      const res = await fetch(appUrl);
      if (res.ok) return;
    } catch {
      // not up yet
    }
    await sleep(200);
  }
  throw new Error(`vite did not serve ${appUrl}\n${child.log()}`);
}

function startChrome() {
  const child = spawn(
    "google-chrome",
    [
      "--headless=new",
      "--disable-gpu",
      "--no-sandbox",
      "--hide-scrollbars",
      `--remote-debugging-port=9222`,
      `--user-data-dir=${chromeDir}`,
      "--window-size=1280,800",
      "about:blank",
    ],
    { stdio: ["ignore", "pipe", "pipe"] },
  );
  let log = "";
  child.stderr.on("data", (buf) => {
    log += buf.toString();
  });
  child.stdout.on("data", (buf) => {
    log += buf.toString();
  });
  child.log = () => log;
  return child;
}

async function waitForChrome(child) {
  const deadline = Date.now() + 20000;
  while (Date.now() < deadline) {
    if (child.exitCode != null) {
      throw new Error(`chrome exited ${child.exitCode}\n${child.log()}`);
    }
    try {
      const res = await fetch("http://127.0.0.1:9222/json/version");
      if (res.ok) return await res.json();
    } catch {
      // not up yet
    }
    await sleep(200);
  }
  throw new Error(`chrome debugger did not open\n${child.log()}`);
}

function connect(wsUrl) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(wsUrl);
    let next = 0;
    const pending = new Map();
    const events = [];
    ws.addEventListener("message", (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id && pending.has(msg.id)) {
        const slot = pending.get(msg.id);
        pending.delete(msg.id);
        if (msg.error) slot.reject(new Error(JSON.stringify(msg.error)));
        else slot.resolve(msg.result);
      } else if (msg.method) {
        events.push(msg);
      }
    });
    ws.addEventListener("error", () => reject(new Error("chrome websocket failed")));
    ws.addEventListener("open", () => {
      const send = (method, params = {}) =>
        new Promise((res, rej) => {
          const id = ++next;
          pending.set(id, { resolve: res, reject: rej });
          ws.send(JSON.stringify({ id, method, params }));
        });
      resolve({
        send,
        close: () => ws.close(),
        consoleErrors: () =>
          events
            .filter((e) => e.method === "Runtime.exceptionThrown")
            .map((e) => JSON.stringify(e.params).slice(0, 500)),
      });
    });
  });
}

async function waitForText(send, text, timeout = 10000) {
  const expr = `document.body && document.body.innerText.includes(${JSON.stringify(text)})`;
  const deadline = Date.now() + timeout;
  let last = "";
  while (Date.now() < deadline) {
    const result = await send("Runtime.evaluate", { expression: expr, returnByValue: true });
    if (result.result?.value) return;
    const dump = await send("Runtime.evaluate", {
      expression: "document.body ? document.body.innerText.slice(0, 400) : ''",
      returnByValue: true,
    });
    last = dump.result?.value ?? "";
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${JSON.stringify(text)}. Page text:\n${last}`);
}

async function setViewport(send, width, height) {
  await send("Emulation.setDeviceMetricsOverride", {
    width,
    height,
    deviceScaleFactor: 1,
    mobile: false,
  });
}

async function shot(send, file, width, height) {
  await send("Runtime.evaluate", { expression: "document.fonts ? document.fonts.ready : 0", awaitPromise: true });
  const png = await send("Page.captureScreenshot", {
    format: "png",
    clip: { x: 0, y: 0, width, height, scale: 1 },
    captureBeyondViewport: false,
  });
  writeFileSync(file, Buffer.from(png.data, "base64"));
}

async function fill(send, selector, value) {
  const expr = `(() => {
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return false;
    const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value").set.call(el, ${JSON.stringify(value)});
    el.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  })()`;
  const result = await send("Runtime.evaluate", { expression: expr, returnByValue: true });
  if (!result.result?.value) throw new Error(`could not fill ${selector}`);
}

function ffmpeg(args) {
  const result = spawnSync("ffmpeg", ["-y", ...args], { stdio: "inherit" });
  if (result.status !== 0) process.exit(result.status ?? 1);
}

async function main() {
  ensureShimResolution();
  mkdirSync(path.join(repo, "static"), { recursive: true });
  mkdirSync(path.join(repo, "website/public/home"), { recursive: true });

  const vite = startVite();
  const chrome = startChrome();
  let session;
  try {
    await waitForVite(vite);
    await waitForChrome(chrome);
    const targets = await fetch("http://127.0.0.1:9222/json/list").then((res) => res.json());
    let page = targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl);
    if (!page) {
      const created = await fetch("http://127.0.0.1:9222/json/new?about:blank").then((res) => res.json());
      page = created;
    }
    if (!page?.webSocketDebuggerUrl) {
      throw new Error(`no Chrome page target\n${JSON.stringify(targets).slice(0, 800)}`);
    }
    session = await connect(page.webSocketDebuggerUrl);
    const { send } = session;
    await send("Page.enable");
    await send("Runtime.enable");

    await setViewport(send, WIDTH, HEIGHT);
    await send("Page.navigate", { url: appUrl });
    await waitForText(send, "Ask your first question");
    await shot(send, path.join(outDir, "base.png"), WIDTH, HEIGHT);

    await fill(send, "#ask-input", "What is each person working on right now?");
    await send("Runtime.evaluate", {
      expression: "document.querySelector('.composer button[type=submit]').click()",
    });
    await waitForText(send, "New person: Sam?");
    await sleep(200);
    const askPng = path.join(repo, "website/public/home/ask.png");
    await shot(send, askPng, WIDTH, HEIGHT);

    await send("Runtime.evaluate", { expression: "location.hash = '#changes'" });
    await waitForText(send, "Undo this batch");
    await sleep(150);
    const changesPng = path.join(repo, "website/public/home/changes.png");
    await shot(send, changesPng, WIDTH, HEIGHT);

    await setViewport(send, CAPTURE_W, CAPTURE_H);
    await send("Page.navigate", { url: `${appUrl}?window=capture` });
    await waitForText(send, "Quick note");
    await fill(send, "#cap", "Assigned ticket ABC-123 to Alex");
    await sleep(150);
    await shot(send, path.join(outDir, "capture.png"), CAPTURE_W, CAPTURE_H);

    const errors = session.consoleErrors();
    if (errors.length) {
      console.error(errors.slice(0, 8).join("\n"));
    }
  } finally {
    session?.close();
    chrome.kill("SIGKILL");
    vite.kill("SIGKILL");
    removeShimLink();
  }

  const frame = path.join(outDir, "frame-capture.png");
  ffmpeg([
    "-i",
    path.join(outDir, "base.png"),
    "-i",
    path.join(outDir, "capture.png"),
    "-filter_complex",
    "overlay=(W-w)/2:(H-h)/2",
    frame,
  ]);

  const gif = path.join(repo, "static/marketing.gif");
  const hold = "1.6";
  ffmpeg([
    "-loop",
    "1",
    "-t",
    hold,
    "-i",
    frame,
    "-loop",
    "1",
    "-t",
    hold,
    "-i",
    path.join(repo, "website/public/home/ask.png"),
    "-loop",
    "1",
    "-t",
    hold,
    "-i",
    path.join(repo, "website/public/home/changes.png"),
    "-filter_complex",
    "[0:v]scale=960:-1:flags=lanczos,fps=8,format=rgb24[a];[1:v]scale=960:-1:flags=lanczos,fps=8,format=rgb24[b];[2:v]scale=960:-1:flags=lanczos,fps=8,format=rgb24[c];[a][b][c]concat=n=3:v=1:a=0,split[s0][s1];[s0]palettegen=stats_mode=diff:max_colors=80[p];[s1][p]paletteuse=dither=bayer:bayer_scale=4",
    "-loop",
    "0",
    gif,
  ]);

  rmSync(outDir, { recursive: true, force: true });
  const size = readFileSync(gif).length;
  console.log(`wrote static/marketing.gif (${Math.round(size / 1024)} KB) and website/public/home/{ask,changes}.png`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});

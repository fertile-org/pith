#!/usr/bin/env node
// Publishes the README logo from assets/brand/pith-logo.svg.
//
//   node scripts/gen-logo.mjs
//
// Coppice's scripts/gen-icons.mjs renders many icon sizes from a brand SVG.
// Pith's desktop icons are already the PNGs in app/src-tauri/icons/. This
// script only refreshes the SVG the README shows. The source SVG is a trace
// of app/src-tauri/icons/icon.png (gold #FFC131, cyan #24C8DB). Drop in a
// replacement at the same path and run this again.

import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const source = join(root, "assets/brand/pith-logo.svg");
const dest = join(root, "website/public/logo.svg");

mkdirSync(dirname(dest), { recursive: true });
copyFileSync(source, dest);
console.log("wrote website/public/logo.svg");

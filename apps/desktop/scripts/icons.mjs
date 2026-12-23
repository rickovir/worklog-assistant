// Creates the icon files from the drawings in src-tauri/icons/source: `npm run icons`.
//
// `tauri icon` draws every size. This script only chooses the drawing: six blocks are too
// small at 16 pixels, so that size and the tray use small.svg (ADR-0024). Everything else
// `tauri icon` creates, such as icons for phones and the Store, stays in a temporary folder.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const desktop = dirname(dirname(fileURLToPath(import.meta.url)));
const icons = join(desktop, "src-tauri", "icons");
const cli = join(desktop, "node_modules", "@tauri-apps", "cli", "tauri.js");

/** The files `tauri.conf.json` lists. */
const APP_FILES = ["32x32.png", "128x128.png", "128x128@2x.png", "icon.icns", "icon.ico"];

/** Runs `tauri icon` for a drawing; without sizes it creates the default set. */
function draw(drawing, output, ...sizes) {
  const source = join(icons, "source", drawing);
  const png = sizes.flatMap((size) => ["--png", String(size)]);
  execFileSync(process.execPath, [cli, "icon", source, "--output", output, ...png], { cwd: desktop, stdio: "inherit" });
}

/** Replaces the 16 pixel image of an .ico file, whose images are PNG files. */
function replaceSmallest(ico, png) {
  const HEADER = 6;
  const ENTRY = 16;
  const count = ico.readUInt16LE(4);
  const entries = Array.from({ length: count }, (_, i) => {
    const entry = Buffer.from(ico.subarray(HEADER + i * ENTRY, HEADER + (i + 1) * ENTRY));
    const start = entry.readUInt32LE(12);
    const image = ico.subarray(start, start + entry.readUInt32LE(8));
    return { entry, image: entry[0] === 16 ? png : image };
  });
  if (entries.filter(({ image }) => image === png).length !== 1) throw new Error("icon.ico has no 16 pixel image");
  let offset = HEADER + count * ENTRY;
  for (const { entry, image } of entries) {
    entry.writeUInt32LE(image.length, 8);
    entry.writeUInt32LE(offset, 12);
    offset += image.length;
  }
  return Buffer.concat([ico.subarray(0, HEADER), ...entries.map((e) => e.entry), ...entries.map((e) => e.image)]);
}

const temp = mkdtempSync(join(tmpdir(), "worklog-icons-"));
try {
  const app = join(temp, "app");
  const stopped = join(temp, "stopped");
  const tracking = join(temp, "tracking");
  draw("app.svg", app);
  draw("small.svg", stopped, 16, 32);
  draw("small-tracking.svg", tracking, 32);

  for (const file of APP_FILES) copyFileSync(join(app, file), join(icons, file));
  const ico = replaceSmallest(readFileSync(join(app, "icon.ico")), readFileSync(join(stopped, "16x16.png")));
  writeFileSync(join(icons, "icon.ico"), ico);
  copyFileSync(join(stopped, "32x32.png"), join(icons, "tray", "stopped.png"));
  copyFileSync(join(tracking, "32x32.png"), join(icons, "tray", "tracking.png"));
} finally {
  rmSync(temp, { recursive: true, force: true });
}

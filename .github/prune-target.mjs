// Removes build outputs this job's builds no longer use, so the Rust cache holds one copy of each.
//
// Swatinem/rust-cache keeps a dependency's outputs by package name, so each time a dependency's
// version or features change, the old copy (`target/<profile>/build/<pkg>/<hash>/`) stays in the
// cache beside the new one. Restoring from the previous key carries them forward forever.
//
// Usage: cargo <build|test --no-run> --message-format=json ... | node prune-target.mjs <target-dir> [--dry-run]
// The messages name every unit the build used, fresh or rebuilt. A package none of whose hashes
// they name is left alone (rust-cache already drops packages that are no longer dependencies), and
// so is one with an output Cargo copied out of its build folder, such as the workspace's binary.
import fs from "node:fs";
import path from "node:path";
import readline from "node:readline";

const [target, flag] = process.argv.slice(2);
if (!target) throw new Error("usage: prune-target.mjs <target-dir> [--dry-run]");
const dryRun = flag === "--dry-run";
const unit = /^(.*\/build\/[^/]+)\/([0-9a-f]{16})(?:\/|$)/;

const used = new Set();
const unplaced = new Set();
for await (const line of readline.createInterface({ input: process.stdin })) {
  if (!line.startsWith("{")) continue;
  const msg = JSON.parse(line);
  for (const p of [...(msg.filenames ?? []), msg.executable, msg.out_dir]) {
    if (!p) continue;
    const m = unit.exec(path.resolve(p).replaceAll("\\", "/"));
    if (m) used.add(`${m[1]}/${m[2]}`);
    // A package_id ends in "#name@version", and the build folder is named after the package.
    else if (msg.package_id) unplaced.add(msg.package_id.replace(/^.*#/, "").replace(/@[^@]*$/, ""));
  }
}
if (used.size === 0) throw new Error("no build outputs in the messages: was --message-format=json passed?");

function size(p) {
  const s = fs.lstatSync(p);
  return s.isDirectory() ? fs.readdirSync(p).reduce((t, n) => t + size(path.join(p, n)), 0) : s.size;
}

const dirs = (p) => (fs.existsSync(p) ? fs.readdirSync(p, { withFileTypes: true }).filter((d) => d.isDirectory()).map((d) => path.join(p, d.name)) : []);
// target/<profile>/build and target/<triple>/<profile>/build.
const builds = [...dirs(target), ...dirs(target).flatMap(dirs)].map((d) => path.join(d, "build")).filter(fs.existsSync);

let freed = 0, removed = 0;
for (const pkg of builds.flatMap(dirs)) {
  if (unplaced.has(path.basename(pkg))) continue;
  const key = path.resolve(pkg).replaceAll("\\", "/");
  const hashes = dirs(pkg).filter((h) => /^[0-9a-f]{16}$/.test(path.basename(h)));
  if (!hashes.some((h) => used.has(`${key}/${path.basename(h)}`))) continue;
  for (const h of hashes) {
    if (used.has(`${key}/${path.basename(h)}`)) continue;
    freed += size(h);
    removed++;
    if (!dryRun) fs.rmSync(h, { recursive: true, force: true });
  }
}
console.log(`${dryRun ? "Would remove" : "Removed"} ${removed} unused build outputs, ${(freed / 2 ** 20).toFixed(0)} MB; ${used.size} in use.`);

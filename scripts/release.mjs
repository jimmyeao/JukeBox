#!/usr/bin/env node
// Release JukeBox: node scripts/release.mjs X.Y.Z [--dry-run]
//
// Bumps the version in package.json, src-tauri/Cargo.toml and
// src-tauri/tauri.conf.json, runs the tests, commits, tags vX.Y.Z and
// pushes. The release workflow builds a draft for signing and review.
// Run it from a clean, up-to-date master.
import { execSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";

const [version, flag] = process.argv.slice(2);
const dry = flag === "--dry-run";
if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
  console.error("Usage: node scripts/release.mjs X.Y.Z [--dry-run]");
  process.exit(1);
}
const sh = (cmd, opts = {}) => execSync(cmd, { stdio: "inherit", ...opts });
const out = (cmd) => execSync(cmd, { encoding: "utf8" }).trim();

if (out("git branch --show-current") !== "master") throw new Error("Release from master.");
if (out("git status --porcelain")) throw new Error("Commit or stash your changes first.");
if (out(`git tag -l v${version}`)) throw new Error(`v${version} already exists.`);

const edit = (file, fn) => {
  const before = readFileSync(file, "utf8");
  const after = fn(before);
  if (after === before) throw new Error(`Couldn't find the version in ${file}.`);
  if (!dry) writeFileSync(file, after);
  console.log(`${dry ? "would update" : "updated"} ${file}`);
};
edit("package.json", (s) => s.replace(/("version":\s*")[^"]+(")/, `$1${version}$2`));
edit("src-tauri/tauri.conf.json", (s) => s.replace(/("version":\s*")[^"]+(")/, `$1${version}$2`));
edit("src-tauri/Cargo.toml", (s) => s.replace(/^(version\s*=\s*")[^"]+(")/m, `$1${version}$2`));

if (dry) {
  console.log(`Dry run: would test, commit, tag v${version} and push.`);
  process.exit(0);
}
sh("cargo test --lib", { cwd: "src-tauri" });
sh("npm install --package-lock-only --ignore-scripts");
sh("cargo update -p jukebox --offline", { cwd: "src-tauri" });
sh("git add package.json package-lock.json src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/tauri.conf.json");
sh(`git commit -m "Release v${version}"`);
sh(`git tag v${version}`);
sh("git push origin master");
sh(`git push origin v${version}`);
console.log(`Pushed v${version}. The release workflow prepares a draft. Publication is disabled.`);

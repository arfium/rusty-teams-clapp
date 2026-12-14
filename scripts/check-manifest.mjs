#!/usr/bin/env node
// The check nothing else performs: does clatch.json still describe THIS code, and does this
// code still reach everything upstream can do?
//
// `clatch validate` reads the manifest and the compiler reads the code; neither can tell they
// disagree. For Teams there is a third party: rusty-teams, whose engine grows. Its sync
// engine's methods, its MCP tools and its probe's commands are read from rusty-teams/, so a
// capability upstream adds fails here until a verb reaches it or UNEXPOSED says why not.
//
// Pure text + JSON + git, no toolchain.
//
// usage: node scripts/check-manifest.mjs

import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), "utf8");
const json = (rel) => JSON.parse(read(rel));
const walk = (rel) => fs.readdirSync(path.join(ROOT, rel), { withFileTypes: true }).flatMap((entry) =>
  entry.isDirectory() ? walk(path.join(rel, entry.name)) : entry.name.endsWith(".rs") ? [path.join(rel, entry.name)] : []);

const problems = [];
const check = (cond, msg) => { if (!cond) problems.push(msg); };

const manifest = json("clatch.json");
const pkg = json("package.json");
const cargo = read("Cargo.toml");
const cliRs = read("src/cli.rs");
const ours = walk("src").map(read).join("\n");
const c = manifest.connector ?? {};

// ── 1. the manifest's required shape ─────────────────────────────────────────────────
check(manifest.manifestVersion === 1, "manifestVersion must be 1");
for (const f of ["id", "name", "description", "version"]) {
  check(typeof manifest[f] === "string" && manifest[f].length > 0, `clatch.json: ${f} is required`);
}
// The store text is read by a person deciding whether to install, not by an agent or a
// developer: what it does for them, in plain words, short. How it is built is README's job.
const STORE_WORDS = /\b(CLI|MCP|API|SDK|JSON|IPC|npm|Node|Rust|Tauri|runtime|binary|sidecar|socket|stdout|webview|window|pinned|command[ -]line|script|engine|headless|CDP|Graph|SQLite|cache|MIT)\b|\bv?\d+\.\d+(\.\d+)?\b/;
for (const [f, max] of [["description", 90], ["about", 500]]) {
  const text = manifest[f] ?? "";
  check(text.length <= max, `clatch.json: ${f} is ${text.length} characters; keep it under ${max}`);
  const word = text.match(STORE_WORDS);
  check(!word, `clatch.json: ${f} says "${word?.[0]}" — say what it does for the person, not how it is built`);
  const agents = (text.match(/\bagents?\b/gi) ?? []).length;
  check(agents <= 1, `clatch.json: ${f} names the agent ${agents} times; the person is the subject, the agent the helper, named once at most`);
}

// ── 2. the type matrix (clappkit/docs/elements.md) — forbidden means REJECTED at install ─
check(manifest.type === "cli", `clatch.json: type is ${JSON.stringify(manifest.type)}; Teams is a clapp:cli`);
check(manifest.protocol === undefined, "a clapp:cli speaks no control pipe — `protocol` is forbidden");
check(manifest.launch === undefined, "a clapp:cli starts no process — `launch` is forbidden");
check(c.signals === undefined, "a clapp:cli has no path back to an agent — `signals` is forbidden");
check(c.login === "auth login" && c.loginCheck === "auth status" && c.logout === "auth logout",
  "connector.login/loginCheck/logout are auth login, auth status, auth logout");

// ── 3. one name, one version ─────────────────────────────────────────────────────────
check(c.cli === "teams", "connector.cli is teams — the name the help and every script type");
check((c.cliBin ?? `bin/${c.cli}`) === `bin/${c.cli}`,
  "connector.cliBin must be the POSIX form bin/<cli> — the depot copy gains .exe on Windows");
check(/^\[\[bin\]\]\s*\nname = "teams"/m.test(cargo), "Cargo.toml: the binary must be named teams");
check(fs.existsSync(path.join(ROOT, "bin/teams")), "bin/teams (the dev entrypoint cliBin names) is missing");
const cargoVersion = cargo.match(/^version = "([^"]+)"/m)?.[1];
for (const [where, v] of [["package.json", pkg.version], ["Cargo.toml", cargoVersion]]) {
  check(v === manifest.version, `version: ${where} is ${v}, clatch.json is ${manifest.version}`);
}
check(read("CHANGELOG.md").includes(`## [${manifest.version}]`), `CHANGELOG.md has no section for ${manifest.version}`);

// ── 4. every declared verb is documented and parsed, and nothing else is ─────────────
const declared = (c.commands ?? []).map((x) => x.name);
check(new Set(declared).size === declared.length, "connector.commands: a name is listed twice");
for (const x of c.commands ?? []) check(x.name && x.about, "connector.commands: every entry needs a name and an about");
const help = cliRs.slice(cliRs.indexOf('pub const HELP: &str = r#"'), cliRs.indexOf('"#;'));
const verbEnum = cliRs.slice(cliRs.indexOf("pub enum Verb {"), cliRs.indexOf("}", cliRs.indexOf("pub enum Verb {")));
const kebab = (name) => name.replace(/([a-z])([A-Z])/g, "$1-$2").toLowerCase();
const parsed = [...verbEnum.matchAll(/^ {4}([A-Z][A-Za-z]+)(?:\(|,)/gm)].map((m) => kebab(m[1]));
for (const v of declared) {
  check(new RegExp(`^  teams ${v}\\b`, "m").test(help), `\`teams ${v}\` is declared but \`teams help\` does not document it`);
  check(parsed.includes(v), `\`teams ${v}\` is declared but src/cli.rs has no such verb`);
}
for (const v of parsed) {
  check(declared.includes(v), `src/cli.rs answers \`teams ${v}\`, which is not declared — ungrantable and invisible`);
}
// Every subcommand of a verb is named on that verb's line of the help.
for (const m of cliRs.matchAll(/pub enum ([A-Z][a-z]+) \{([\s\S]*?)\n\}/g)) {
  const verb = kebab(m[1]);
  if (!declared.includes(verb)) continue;
  // Its lines: each one starting `  teams <verb> `, with what follows up to the next verb.
  const line = help.split(/\n(?=  teams )/).filter((part) => part.startsWith(`  teams ${verb} `)).join("\n");
  for (const sub of m[2].matchAll(/^ {4}([A-Z][A-Za-z]+)\b/gm)) {
    check(line.includes(kebab(sub[1])), `\`teams ${verb} ${kebab(sub[1])}\` is missing from the \`teams ${verb}\` line of \`teams help\``);
  }
}

// ── 5. the pictures (format.md § Picture limits), read from the bytes as Clatch does ──
const pngSize = (b) => b.length > 24 && b.readUInt32BE(0) === 0x89504e47 ? [b.readUInt32BE(16), b.readUInt32BE(20)] : null;
for (const [field, rule] of [["icon", { square: true, min: 512, max: 1024, kib: 1024 }],
                             ["banner", { minW: 3440, minH: 512, aspect: 215 / 32, kib: 2048 }]]) {
  const rel = manifest[field];
  if (!rel) continue;
  const file = path.join(ROOT, rel);
  if (!fs.existsSync(file)) { check(false, `clatch.json declares ${field} ${rel}, which is not in this repo`); continue; }
  const buf = fs.readFileSync(file);
  const kib = Math.round(buf.length / 1024);
  check(kib <= rule.kib, `${rel} is ${kib} KiB; the limit is ${rule.kib / 1024} MiB`);
  const size = pngSize(buf);
  check(size, `${rel} must be a PNG`);
  if (!size) continue;
  const [w, h] = size;
  if (rule.square) {
    check(w === h, `${rel} is ${w}x${h}; an icon is square`);
    check(w >= rule.min && w <= rule.max, `${rel} is ${w}px; an icon is ${rule.min}-${rule.max}`);
  } else {
    check(w >= rule.minW && h >= rule.minH, `${rel} is ${w}x${h}; a banner is at least ${rule.minW}x${rule.minH}`);
    check(Math.abs(w / h - rule.aspect) < 0.05, `${rel} is ${(w / h).toFixed(2)}:1; a banner is 215:32`);
  }
}

// ── 6. the vendored upstream: pinned and untouched ───────────────────────────────────
const pin = pkg["rusty-teams"]?.commit;
check(/^[0-9a-f]{40}$/.test(pin ?? ""), "package.json: rusty-teams.commit must be the full sha of the vendored upstream commit");
const git = (...args) => {
  try { return execFileSync("git", ["-C", ROOT, ...args], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim(); }
  catch { return null; }
};
if (pin && git("rev-parse", "--is-inside-work-tree") === "true") {
  const want = git("rev-parse", `${pin}^{tree}`);
  const shallow = git("rev-parse", "--is-shallow-repository") === "true";
  check(want !== null, shallow
    ? `rusty-teams.commit ${pin.slice(0, 9)} is not in this shallow clone — fetch the whole history (actions/checkout: fetch-depth: 0)`
    : `rusty-teams.commit ${pin.slice(0, 9)} is not in this repository — git fetch upstream`);
  if (want) check(git("rev-parse", "HEAD:rusty-teams") === want,
    `rusty-teams/ in HEAD is not upstream's tree at ${pin.slice(0, 9)} — merge upstream, never edit rusty-teams/`);
  check(git("status", "--porcelain", "--", "rusty-teams") === "", "rusty-teams/ has local changes — upstream's files stay as upstream wrote them");
}
const upstreamLicense = read("rusty-teams/LICENSE");
check(/MIT License/.test(upstreamLicense), "rusty-teams/LICENSE is no longer MIT — read it before shipping");

// ── 7. everything upstream can do, reachable ─────────────────────────────────────────
// The sync engine: every public async method is called by a verb, or named here with why not.
const UNEXPOSED = {
  // Covered by the more general call a verb makes.
  send_message: "send_message_with_extras", send_message_with_mentions: "send_message_with_extras",
  reply_to: "reply_to_with_extras", reply_to_with_mentions: "reply_to_with_extras",
  post_to_channel: "post_to_channel_with_extras", post_to_channel_with_mentions: "post_to_channel_with_extras",
  edit_message: "edit_message_html", edit_message_with_mentions: "edit_message_html",
  upload_attachment_file: "upload_attachment", share_attachment: "upload_attachment", discard_attachment: "upload_attachment",
  fetch_chat_message: "refresh_message", fetch_until_cached: "fetch_newer", load_window_page: "load_window",
  open_post: "refresh_thread", refresh_receipts_debounced: "refresh_receipts", picker_recent: "recent_cloud_files",
  server_suggestions: "server_query", server_suggestions_without_email_lookup: "server_query",
  post_follow_states: "set_post_followed", change_folders: "move_to_folder and remove_from_folder",
  // The window's own state: its composer, pickers, settings pages and background upkeep.
  attach_link_preview: "the composer's link preview card", link_preview_for: "the composer's link preview card",
  pasted_image: "the composer's paste", rewrite_draft: "Copilot rewriting the composer's draft",
  search_gifs: "the composer's GIF picker", post_announcement: "the composer's announcement banner designer",
  attach_cloud_file: "the composer's cloud file picker", update_scheduled: "editing in the composer; unschedule and schedule again",
  card_refresh: "a card refreshing itself on screen", card_search: "typeahead in a card field on screen",
  card_app: "a card dialog's app frame", chat_apps: "a card dialog's app frame", dialog_identity: "a card dialog's app frame",
  task_submit: "a card dialog the window renders",
  set_default_reactions: "the window's reaction bar", set_skin_tone: "the window's emoji picker",
  set_section_enabled: "the window's sidebar sections", set_folder_expanded: "the window's sidebar folders",
  sound_settings: "the window's sounds", save_sound_settings: "the window's sounds",
  refresh_chat_settings: "the window's chat settings page", save_chat_setting: "the window's chat settings page",
  language_settings: "the window's translation settings", patch_language_settings: "the window's translation settings",
  translation_languages: "the window's language picker; `translate --to` takes any code",
  language_stamps: "the window's automatic translation", recording_policy: "the call window's recording button",
  allow_priority_messages: "the composer's urgent toggle; --importance urgent asks Teams directly",
  fetch_public_image: "link preview pictures in the window",
  handle_receipt_event: "the window's live receipts", handle_receipt_status: "the window's live receipts",
  heal_all_forwards: "the window's background upkeep", resubscribe_presence: "the window's background upkeep",
};
const engineMethods = new Set();
for (const rel of walk("rusty-teams/crates/core/src")) {
  const src = read(rel);
  for (const block of src.split(/^impl/m).slice(1)) {
    if (!/^(<[^>]*>)?\s+SyncEngine\b/.test(block)) continue;
    for (const m of block.matchAll(/^ {4}pub async fn ([a-z_0-9]+)/gm)) engineMethods.add(m[1]);
  }
}
check(engineMethods.size > 100, `found only ${engineMethods.size} engine methods in rusty-teams/crates/core — has upstream moved them?`);
for (const method of engineMethods) {
  const called = new RegExp(`\\.${method}\\(`).test(ours);
  check(called || UNEXPOSED[method], `upstream's engine can \`${method}\`, which no verb reaches and UNEXPOSED does not explain`);
  check(!(called && UNEXPOSED[method]), `\`${method}\` is reached by a verb; take it out of UNEXPOSED`);
}
for (const method of Object.keys(UNEXPOSED)) {
  check(engineMethods.has(method), `UNEXPOSED names \`${method}\`, which upstream's engine no longer has`);
}

// Upstream's MCP tools, each one by name in `teams mcp`, or named here with why not.
const MCP_UNEXPOSED = { schedule_wakeup: "resumes sessions rusty-teams' window started; a clapp starts none" };
const upstreamTools = [...read("rusty-teams/crates/mcp/src/tools.rs").matchAll(/#\[tool\([\s\S]*?\)\]\s*async fn ([a-z_]+)/g)].map((m) => m[1]);
check(upstreamTools.length >= 10, `found only ${upstreamTools.length} MCP tools upstream — has tools.rs moved?`);
const mcpRs = read("src/mcp.rs");
const mcpAbout = (c.commands ?? []).find((x) => x.name === "mcp")?.about ?? "";
for (const tool of upstreamTools) {
  if (MCP_UNEXPOSED[tool]) continue;
  check(new RegExp(`async fn ${tool}\\(`).test(mcpRs), `upstream's MCP tool \`${tool}\` has no counterpart in src/mcp.rs`);
  check(mcpAbout.includes(tool) && help.includes(tool), `MCP tool \`${tool}\` is not named in \`teams mcp\`'s about and help`);
}

// Upstream's own command line (teams-probe), each command with its verb here.
const PROBE = { me: "auth status", chats: "chats list", sync: "chats list", open: "read messages" };
const probe = read("rusty-teams/crates/cli/src/main.rs");
const probeEnum = probe.slice(probe.indexOf("enum Command {"), probe.indexOf("\n}", probe.indexOf("enum Command {")));
for (const m of probeEnum.matchAll(/^ {4}([A-Z][a-z]+)\b/gm)) {
  const word = m[1].toLowerCase();
  check(PROBE[word], `upstream's teams-probe has \`${word}\`, which PROBE does not map to a verb`);
}

// ── 8. the platforms: macOS here, Windows where its workflow exists ──────────────────
check(fs.existsSync(path.join(ROOT, ".github/workflows/windows.yml")), "the Windows depot's workflow is missing");
check(/x86_64-pc-windows-msvc[\s\S]*crt-static/.test(read(".cargo/config.toml")),
  ".cargo/config.toml must link the C runtime statically on Windows, or teams.exe needs VCRUNTIME140.dll");

// ── verdict ─────────────────────────────────────────────────────────────────────────
if (problems.length) {
  console.error("✗ FAIL — the manifest and the code disagree:");
  for (const p of problems) console.error(`    · ${p}`);
  process.exit(1);
}
console.log(`✓ ${manifest.id} ${manifest.version} — a clapp:cli with ${declared.length} commands; ${engineMethods.size} engine methods and ${upstreamTools.length} MCP tools of rusty-teams accounted for`);

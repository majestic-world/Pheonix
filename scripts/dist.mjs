#!/usr/bin/env node
// Builds the release binary and the Inno Setup installer with compact, step-based output.
// Usage: node scripts/dist.mjs   (or `make dist`). Override the compiler path with ISCC=<path>.

import { spawn } from "node:child_process";
import { statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const iscc = process.env.ISCC ?? "C:\\Program Files (x86)\\Inno Setup 6\\ISCC.exe";
const installer = join(root, "dist", "Phoenix Installer.exe");

const out = process.stdout;
const tty = out.isTTY === true;
const color = tty && !("NO_COLOR" in process.env);
const paint = (code) => (text) => (color ? `\x1b[${code}m${text}\x1b[0m` : text);
const bold = paint("1");
const dim = paint("2");
const red = paint("31");
const green = paint("32");
const cyan = paint("36");
const yellow = paint("33");

const FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const ANSI = /\x1b\[[0-9;?]*[A-Za-z]/g;

let running = null; // child process of the active step, killed on Ctrl+C

function formatTime(ms) {
	const s = Math.round(ms / 1000);
	return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
}

function bar(done, total, width = 20) {
	const filled = Math.round((done / total) * width);
	return "▰".repeat(filled) + "▱".repeat(width - filled);
}

function step(title) {
	const start = Date.now();
	let detail = "";
	let frame = 0;
	let timer = null;

	const render = () => {
		const time = formatTime(Date.now() - start);
		// Keep the line within the terminal so `\r` can redraw it in place.
		const room = (out.columns ?? 80) - title.length - time.length - 6;
		const text = detail.length > room ? `${detail.slice(0, Math.max(0, room - 1))}…` : detail;
		out.write(`\r\x1b[2K${cyan(FRAMES[frame])} ${title} ${dim(text)} ${dim(time)}`);
		frame = (frame + 1) % FRAMES.length;
	};

	if (tty) {
		out.write("\x1b[?25l");
		render();
		timer = setInterval(render, 80);
	} else {
		out.write(`› ${title}\n`);
	}

	const finish = (mark, note) => {
		clearInterval(timer);
		const suffix = [note, formatTime(Date.now() - start)].filter(Boolean).join(" · ");
		out.write(`${tty ? "\r\x1b[2K" : ""}${mark} ${title} ${dim(suffix)}\n`);
		if (tty) out.write("\x1b[?25h");
	};

	return {
		update(text) {
			detail = text;
		},
		succeed: (note) => finish(green("✔"), note),
		fail: (note) => finish(red("✖"), note),
	};
}

/** Runs a command, feeding each stdout/stderr line (split on `\r` too) to `onLine`. */
function run(command, args, { env, onLine }) {
	return new Promise((resolve, reject) => {
		const child = spawn(command, args, { cwd: root, env: { ...process.env, ...env }, windowsHide: true });
		running = child;
		const feed = (stream) => {
			let rest = "";
			stream.setEncoding("utf8");
			stream.on("data", (chunk) => {
				const parts = (rest + chunk).split(/\r\n|\r|\n/);
				rest = parts.pop();
				for (const line of parts) onLine(line.replace(ANSI, ""));
			});
			stream.on("end", () => rest && onLine(rest.replace(ANSI, "")));
		};
		feed(child.stdout);
		feed(child.stderr);
		child.on("error", reject);
		child.on("close", (code) => {
			running = null;
			resolve(code);
		});
	});
}

function abort(task, note, log) {
	task.fail(note);
	if (log.length > 0) out.write(`\n${log.join("\n")}\n`);
	process.exit(1);
}

process.on("SIGINT", () => {
	running?.kill();
	if (tty) out.write("\x1b[?25h\n");
	process.exit(130);
});

const started = Date.now();
out.write(`\n${bold("Phoenix")} ${dim("· instalador de distribuição")}\n\n`);

// 1. Version from Cargo.toml (`cargo pkgid` ends in `#phoenix@<version>`).
let version = "";
{
	const task = step("Lendo versão");
	const log = [];
	const code = await run("cargo", ["pkgid"], {
		onLine: (line) => line.trim() && log.push(line),
	}).catch((error) => abort(task, error.message, log));
	version = log.at(-1)?.split("@").pop() ?? "";
	if (code !== 0 || !version) abort(task, "falha no cargo pkgid", log);
	task.succeed(`v${version}`);
}

// 2. Release binary. Cargo only draws its progress bar on a TTY unless forced.
{
	const task = step("Compilando release");
	const log = [];
	let compiled = 0;
	let warnings = 0;
	const code = await run("cargo", ["build", "--release"], {
		env: { CARGO_TERM_PROGRESS_WHEN: "always", CARGO_TERM_PROGRESS_WIDTH: "400", CARGO_TERM_COLOR: "never" },
		onLine(line) {
			const progress = line.match(/^\s*Building \[[^\]]*\]\s+(\d+)\/(\d+)(?::\s*(.*))?$/);
			if (progress) {
				const [, done, total, crates = ""] = progress;
				// The forced progress width pads the crate list with spaces.
				task.update(`${bar(+done, +total)} ${done}/${total} ${crates.trim()}`);
				return;
			}
			const compiling = line.match(/^\s*Compiling (\S+)/);
			if (compiling) {
				compiled += 1;
				task.update(compiling[1]);
				return;
			}
			const summary = line.match(/generated (\d+) warnings?/);
			if (summary) warnings += +summary[1];
			if (line.trim() && !/^\s*Finished /.test(line)) log.push(line);
		},
	}).catch((error) => abort(task, error.message, log));
	if (code !== 0) abort(task, "a compilação falhou", log);
	const notes = [compiled === 0 ? "já atualizado" : `${compiled} ${compiled === 1 ? "crate" : "crates"}`];
	if (warnings > 0) notes.push(yellow(`${warnings} ${warnings === 1 ? "aviso" : "avisos"}`));
	task.succeed(notes.join(" · "));
}

// 3. Installer.
{
	const task = step("Gerando instalador");
	const log = [];
	const code = await run(iscc, ["/Q", `/DMyAppVersion=${version}`, "setup.iss"], {
		onLine: (line) => line.trim() && log.push(line),
	}).catch((error) => abort(task, `ISCC não encontrado em ${iscc} (defina ISCC=<caminho>): ${error.message}`, log));
	if (code !== 0) abort(task, "o Inno Setup falhou", log);
	const size = (statSync(installer).size / 1024 / 1024).toFixed(1);
	task.succeed(`${size} MB`);
}

out.write(`\n${green("Pronto")} em ${bold(formatTime(Date.now() - started))} → ${cyan(join("dist", "Phoenix Installer.exe"))}\n\n`);

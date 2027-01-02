import { spawn } from "node:child_process";
import fs from "node:fs";
import module from "node:module";
import os from "node:os";
import path from "node:path";
import url from "node:url";
import getExePath from "./getExePath.js";

// Node makes piped stdio non-blocking. Restore blocking mode before Rust uses it.
if (!process.stdout.isTTY) process.stdout._handle?.setBlocking?.(true);
if (!process.stdin.isTTY) process.stdin._handle?.setBlocking?.(true);
if (!process.stderr.isTTY) process.stderr._handle?.setBlocking?.(true);

let exe;
try {
    exe = getExePath({ fs, module, path, url });
}
catch (e) {
    console.error(`tsrs: ${e.message}`);
    process.exit(1);
}
const args = process.argv.slice(2);

// Node >= 22.15 / 23.11: replace this process with the binary, so exit codes and signals need no forwarding.
if (process.platform !== "win32" && typeof process.execve === "function") {
    try {
        // Pass env explicitly to work around https://github.com/nodejs/node/pull/60029.
        process.execve(exe, [exe, ...args], process.env);
    }
    catch {
        // Not permitted here (e.g. worker or sandbox); fall back to a child process.
    }
}

const child = spawn(exe, args, { stdio: "inherit", windowsHide: true });

const forwarded = ["SIGINT", "SIGTERM", "SIGHUP", "SIGQUIT", "SIGBREAK"];
const handlers = new Map();
for (const signal of forwarded) {
    const handler = () => child.kill(signal);
    try {
        process.on(signal, handler);
        handlers.set(signal, handler);
    }
    catch {
        // Signal not supported on this platform.
    }
}

child.on("error", e => {
    console.error(`tsrs: failed to run ${exe}: ${e.message}`);
    process.exit(1);
});

child.on("exit", (code, signal) => {
    for (const [s, handler] of handlers) process.off(s, handler);
    if (signal) {
        // Die the same way the binary did, so callers see the signal rather than an exit code. Node ignores SIGPIPE,
        // so then exit with the status a shell gives that signal.
        process.exitCode = 128 + os.constants.signals[signal];
        process.kill(process.pid, signal);
        return;
    }
    process.exit(code ?? 1);
});

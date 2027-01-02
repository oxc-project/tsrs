#!/usr/bin/env node
// Summarize a CPU profile as a short Markdown report, or compare two: time by thread, library and function, and the
// callers and callees of the hottest functions. Reads samply profiles (`samply record --save-only
// --unstable-presymbolicate`, with the `.syms.json` file samply writes next to it), `perf script` output and folded
// stacks. Function names are shortened in the report and kept whole in `--tsv`. docs/DEBUGGING.md "Profiling".
import fs from "node:fs";
import path from "node:path";
import readline from "node:readline";
import zlib from "node:zlib";
import { args, json, main, requireValue, write } from "../lib/cli.mjs";

const USAGE = `Summarize a CPU profile as Markdown, or compare two.

  vp run perf:summary <profile>
  vp run perf:summary <base profile> <new profile>

A profile is a samply profile (.json or .json.gz; its .syms.json is found next to it), \`perf script\` output, or
folded stacks (one "root;...;leaf count" line per stack). \`vp run\` starts in the repository root, so give relative
paths from there.

  --top N         rows per table
  --detail N      how many of the top self-time functions get a callers and callees table
  --neighbours N  rows in each callers and callees table
  --width N       longest function name before generic arguments are shortened
  --thread RE     only threads whose name or id matches (tsrs names its checker threads "checker")
  --focus RE      only stacks through a matching function, starting from its outermost frame
  --syms FILE     samply symbol file, when it is not next to the profile
  --tsv FILE      also write every function with its full name, self and total time, tab-separated
  --out FILE      write the report to FILE instead of standard output
  --full-names    keep crate and module paths in function names`;

// ---------------------------------------------------------------------------------------------------------------
// Loading. Every format becomes { kind, metric, unit, threads, funcs, paths, notes }: one path per distinct stack
// of a thread, root first, as indexes into funcs ({ name, lib }), with the time or event count spent in it.

class Profile {
    constructor(kind, file) {
        Object.assign(this, { kind, file, metric: "", unit: "", threads: [], funcs: [], paths: [], notes: [] });
        this.funcIds = new Map();
    }
    func(name, lib = "") {
        const key = `${name}\0${lib}`;
        let id = this.funcIds.get(key);
        if (id === undefined) {
            id = this.funcs.length;
            this.funcs.push({ name, lib });
            this.funcIds.set(key, id);
        }
        return id;
    }
}

const isGzip = (bytes) => bytes.length >= 2 && bytes[0] === 0x1f && bytes[1] === 0x8b;

function openText(file) {
    const head = Buffer.alloc(2);
    const fd = fs.openSync(file, "r");
    fs.readSync(fd, head, 0, 2, 0);
    fs.closeSync(fd);
    const stream = fs.createReadStream(file);
    return isGzip(head) ? stream.pipe(zlib.createGunzip()) : stream;
}

async function load(file, symsFile) {
    requireValue(fs.existsSync(file), `no such profile: ${file}`);
    const lines = readline.createInterface({ input: openText(file), crlfDelay: Infinity });
    const first = [];
    const iterator = lines[Symbol.asyncIterator]();
    // Sniff the format from the first non-empty line, then hand the rest of the stream to its reader.
    for (let next = await iterator.next(); !next.done; next = await iterator.next()) {
        first.push(next.value);
        if (next.value.trim()) break;
    }
    const firstLine = first.at(-1)?.trim() ?? "";
    async function* rest() {
        yield* first;
        for (let next = await iterator.next(); !next.done; next = await iterator.next()) yield next.value;
    }
    if (firstLine.startsWith("{")) {
        const chunks = [];
        for await (const line of rest()) chunks.push(line);
        return loadSamply(JSON.parse(chunks.join("\n")), file, symsFile);
    }
    if (/^\S.*\s\d+(\.\d+)?$/.test(firstLine) && !/:\s/.test(firstLine)) return loadFolded(rest(), file);
    return loadPerfScript(rest(), file);
}

// samply writes the Firefox Profiler's processed format. With --unstable-presymbolicate, function names are
// library-relative addresses ("0x2e4c1") and the symbols are in <profile without .gz>.syms.json.
function loadSamply(raw, file, symsFile) {
    requireValue(Array.isArray(raw.threads) && raw.meta, `${file}: not a samply or Firefox Profiler profile`);
    const p = new Profile("samply", file);
    const symbols = symbolTables(raw, file, symsFile);
    let cpu = 0,
        sampled = 0,
        unresolved = 0;
    for (const thread of raw.threads) {
        const strings = thread.stringArray ?? raw.shared?.stringArray ?? thread.stringTable?._array;
        requireValue(Array.isArray(strings), `${file}: thread ${thread.name} has no string table`);
        const { samples, stackTable, frameTable, funcTable, resourceTable } = thread;
        const cpuDelta = samples.threadCPUDelta;
        // Sum the weight of each stack first: a thread has far fewer distinct stacks than samples.
        const weights = new Map();
        for (let i = 0; i < samples.length; i++) {
            const stack = samples.stack[i];
            if (stack === null || stack === undefined) continue;
            // CPU time since the thread's previous sample (microseconds); idle samples have none.
            const w = cpuDelta ? (cpuDelta[i] ?? 0) / 1000 : (samples.weight?.[i] ?? 1) * raw.meta.interval;
            if (w > 0) weights.set(stack, (weights.get(stack) ?? 0) + w);
        }
        if (cpuDelta) cpu++;
        else sampled++;
        const frameFunc = new Int32Array(frameTable.length).fill(-1);
        const funcOf = (frame) => {
            if (frameFunc[frame] >= 0) return frameFunc[frame];
            const func = frameTable.func[frame];
            let name = strings[funcTable.name[func]];
            const resource = funcTable.resource[func];
            const libIndex = resource >= 0 ? resourceTable.lib[resource] : null;
            const lib =
                libIndex !== null && libIndex !== undefined
                    ? (raw.libs[libIndex]?.name ?? "")
                    : resource >= 0
                      ? (strings[resourceTable.name[resource]] ?? "")
                      : "";
            if (/^0x[0-9a-f]+$/i.test(name)) {
                const address = frameTable.address?.[frame] >= 0 ? frameTable.address[frame] : parseInt(name, 16);
                const symbol = symbols.get(libIndex)?.(address);
                if (symbol) name = symbol;
                else name = `${name} (${lib || "unknown library"})`;
            }
            return (frameFunc[frame] = p.func(name, lib));
        };
        const threadIndex = p.threads.length;
        p.threads.push({ name: thread.name ?? "", tid: String(thread.tid ?? threadIndex) });
        for (const [stack, weight] of weights) {
            const frames = [];
            for (let s = stack; s !== null && s !== undefined && s >= 0; s = stackTable.prefix[s])
                frames.push(funcOf(stackTable.frame[s]));
            frames.reverse();
            const leaf = p.funcs[frames.at(-1)];
            if (/^0x[0-9a-f]+ \(/.test(leaf.name)) unresolved += weight;
            p.paths.push({ thread: threadIndex, frames: Int32Array.from(frames), weight });
        }
    }
    p.metric = sampled && !cpu ? "sampled time" : "CPU time";
    p.unit = "ms";
    if (sampled && cpu) p.notes.push(`${sampled} threads have no CPU deltas; their samples count at the interval.`);
    const total = p.paths.reduce((sum, path) => sum + path.weight, 0);
    if (total && unresolved / total > 0.05)
        p.notes.push(
            `${pct(unresolved, total)} of the time has no symbol. Record with ` +
                "`samply record --unstable-presymbolicate` and keep the .syms.json next to the profile, or pass --syms.",
        );
    return p;
}

// Map each library of the profile to a function that resolves a library-relative address to a symbol name.
function symbolTables(raw, file, symsFile) {
    const result = new Map();
    const candidates = symsFile ? [symsFile] : [`${file.replace(/\.gz$/, "")}.syms.json`, `${file}.syms.json`];
    const found = candidates.find((f) => fs.existsSync(f));
    if (!found) {
        requireValue(!symsFile, `no such symbol file: ${symsFile}`);
        return result;
    }
    const syms = json(found);
    const byCode = new Map(),
        byName = new Map();
    for (const entry of syms.data ?? []) {
        if (entry.code_id) byCode.set(entry.code_id.toUpperCase(), entry);
        if (entry.debug_name) byName.set(entry.debug_name, entry);
    }
    raw.libs.forEach((lib, index) => {
        const entry = byCode.get(lib.codeId?.toUpperCase()) ?? byName.get(lib.debugName);
        if (!entry) return;
        const table = entry.symbol_table ?? [];
        const known = new Map((entry.known_addresses ?? []).map(([address, symbol]) => [address, symbol]));
        const sorted = [...table].sort((a, b) => a.rva - b.rva);
        result.set(index, (address) => {
            const k = known.get(address);
            let symbol = k !== undefined ? table[k] : undefined;
            if (!symbol) {
                let lo = 0,
                    hi = sorted.length - 1;
                while (lo <= hi) {
                    const mid = (lo + hi) >> 1;
                    if (sorted[mid].rva <= address) lo = mid + 1;
                    else hi = mid - 1;
                }
                const s = sorted[hi];
                if (s && address < s.rva + Math.max(s.size ?? 0, 1)) symbol = s;
            }
            return symbol ? syms.string_table[symbol.symbol] : null;
        });
    });
    return result;
}

// `perf script`: a header line per sample ("comm pid/tid [cpu] time: period event:", where only comm, tid and time
// are required), then one indented line per frame, leaf first ("addr symbol+0xoff (dso)"), then a blank line.
const PERF_HEADER = /^(.*?)\s+(\d+)(?:\/(\d+))?\s+(?:\[\d+\]\s+)?\d+\.\d+:\s*(?:(\d+)\s+)?(?:(\S+):(?=\s|$))?/;
const PERF_FRAME = /^\s+(?:[0-9a-fA-F]+\s+)?(.*?)(?:\s+\(([^()]*)\))?$/;
// Clock events count nanoseconds, so their samples add up to CPU time.
const CLOCK_EVENT = /^(cpu-clock|task-clock)(:|$)/;

async function loadPerfScript(lines, file) {
    const p = new Profile("perf script", file);
    const threads = new Map(),
        stacks = new Map(),
        events = new Map();
    let header = null,
        frames = [],
        withoutPeriod = 0,
        mangled = 0;
    const flush = () => {
        if (header && frames.length) {
            let t = threads.get(header.tid);
            if (t === undefined) {
                t = p.threads.length;
                threads.set(header.tid, t);
                p.threads.push({ name: header.comm, tid: header.tid });
            }
            // A thread runs under its parent's name until it sets its own: the last name is the one to report.
            p.threads[t].name = header.comm;
            events.set(header.event, (events.get(header.event) ?? 0) + 1);
            const ids = frames.reverse();
            const key = `${header.event}:${t}:${ids.join(",")}`;
            const path = stacks.get(key);
            if (path) path.weight += header.weight;
            else {
                const created = { thread: t, frames: Int32Array.from(ids), weight: header.weight, event: header.event };
                stacks.set(key, created);
                p.paths.push(created);
            }
        }
        header = null;
        frames = [];
    };
    for await (const line of lines) {
        if (!line.trim()) {
            flush();
            continue;
        }
        if (/^\s/.test(line)) {
            if (!header) continue;
            const m = line.match(PERF_FRAME);
            let [, symbol, dso = ""] = m;
            symbol = symbol.replace(/\+0x[0-9a-fA-F]+$/, "");
            const lib = path.basename(dso);
            if (!symbol || symbol === "[unknown]") symbol = `[unknown] (${lib || "unknown library"})`;
            if (/^_(ZN|R)[0-9A-Za-z_]/.test(symbol)) mangled++;
            frames.push(p.func(symbol, lib));
            continue;
        }
        flush();
        const m = line.match(PERF_HEADER);
        if (!m) continue;
        const [, comm, pid, tid, period, event = "samples"] = m;
        if (period === undefined) withoutPeriod++;
        header = { comm: comm.trim(), tid: tid ?? pid, weight: period === undefined ? 1 : Number(period), event };
    }
    flush();
    requireValue(
        p.paths.length,
        `${file}: no samples with call stacks; record with \`perf record -g\` and keep the comm, tid and time fields`,
    );
    // Counts of different events do not add up: keep the event with the most samples.
    const [event] = [...events].sort((x, y) => y[1] - x[1])[0];
    if (events.size > 1) {
        const others = [...events.keys()].filter((e) => e !== event);
        p.notes.push(`Only \`${event}\` samples are counted; the profile also has ${others.join(", ")}.`);
        p.paths = p.paths.filter((path) => path.event === event);
    }
    if (withoutPeriod) Object.assign(p, { metric: "samples", unit: "samples" });
    else if (CLOCK_EVENT.test(event)) {
        Object.assign(p, { metric: "CPU time", unit: "ms" });
        for (const path of p.paths) path.weight /= 1e6;
    } else Object.assign(p, { metric: event, unit: "events" });
    if (mangled)
        p.notes.push(
            `${mangled} frames have mangled names: pipe \`perf script\` through \`rustfilt\` to demangle them.`,
        );
    return p;
}

async function loadFolded(lines, file) {
    const p = new Profile("folded stacks", file);
    p.threads.push({ name: "all", tid: "all" });
    for await (const line of lines) {
        const m = line.match(/^(.*)\s(\d+(?:\.\d+)?)$/);
        if (!m) continue;
        const frames = m[1].split(";").map((name) => p.func(name.trim()));
        p.paths.push({ thread: 0, frames: Int32Array.from(frames), weight: Number(m[2]) });
    }
    requireValue(p.paths.length, `${file}: no folded stacks`);
    p.metric = "samples";
    p.unit = "samples";
    return p;
}

// ---------------------------------------------------------------------------------------------------------------
// Aggregation.

function aggregate(p, options) {
    const threadRe = options.thread ? new RegExp(options.thread) : null;
    const focusRe = options.focus ? new RegExp(options.focus) : null;
    const keepThread = p.threads.map((t) => !threadRe || threadRe.test(t.name) || threadRe.test(t.tid));
    const focus = focusRe ? p.funcs.map((f) => focusRe.test(f.name) || focusRe.test(shortName(f.name))) : null;
    const n = p.funcs.length;
    const self = new Float64Array(n),
        total = new Float64Array(n),
        seen = new Int32Array(n).fill(-1);
    // Time each function passes to each callee, at its outermost frame: a function that passes nearly all its time
    // to one callee (thread entry points, dispatch wrappers) is left out of the total-time tables.
    const children = new Map();
    const threads = new Map(),
        libs = new Map(),
        kept = [];
    let sum = 0;
    for (const path of p.paths) {
        if (!keepThread[path.thread]) continue;
        let frames = path.frames;
        if (focus) {
            const k = frames.findIndex((f) => focus[f]);
            if (k < 0) continue;
            frames = frames.subarray(k);
        }
        if (!frames.length) continue;
        const w = path.weight,
            index = kept.length;
        kept.push({ thread: path.thread, frames, weight: w });
        sum += w;
        threads.set(path.thread, (threads.get(path.thread) ?? 0) + w);
        const leaf = frames[frames.length - 1];
        self[leaf] += w;
        const lib = p.funcs[leaf].lib || "unknown";
        libs.set(lib, (libs.get(lib) ?? 0) + w);
        for (let k = 0; k < frames.length; k++) {
            const f = frames[k];
            if (seen[f] === index) continue;
            seen[f] = index;
            total[f] += w;
            if (k + 1 < frames.length) {
                const key = f * n + frames[k + 1];
                children.set(key, (children.get(key) ?? 0) + w);
            }
        }
    }
    const dominant = new Float64Array(n);
    for (const [key, w] of children) {
        const f = Math.floor(key / n);
        if (w > dominant[f]) dominant[f] = w;
    }
    const passThrough = (f) => dominant[f] >= 0.98 * total[f];
    return { p, sum, self, total, threads, libs, kept, passThrough };
}

// The callers and callees of one function at its outermost frame in each stack, as shares of its total time.
function neighbours(a, f) {
    const callers = new Map(),
        callees = new Map();
    for (const { frames, weight } of a.kept) {
        const k = frames.indexOf(f);
        if (k < 0) continue;
        const caller = k > 0 ? a.p.funcs[frames[k - 1]].name : "(root)";
        const callee = k + 1 < frames.length ? a.p.funcs[frames[k + 1]].name : "(self)";
        callers.set(caller, (callers.get(caller) ?? 0) + weight);
        callees.set(callee, (callees.get(callee) ?? 0) + weight);
    }
    const sorted = (m) => [...m].sort((x, y) => y[1] - x[1]);
    return { callers: sorted(callers), callees: sorted(callees) };
}

// Threads grouped by name; unnamed threads ("Thread <123>") form one group.
function threadGroups(a) {
    const groups = new Map();
    for (const [t, w] of a.threads) {
        const name = a.p.threads[t].name.replace(/^Thread <\d+>$/, "(unnamed)") || "(unnamed)";
        const g = groups.get(name) ?? { name, count: 0, weight: 0, max: 0 };
        g.count++;
        g.weight += w;
        g.max = Math.max(g.max, w);
        groups.set(name, g);
    }
    return [...groups.values()].sort((x, y) => y.weight - x.weight);
}

const ranked = (values, top) =>
    [...values.keys()]
        .filter((f) => values[f] > 0)
        .sort((x, y) => values[y] - values[x])
        .slice(0, top);

// ---------------------------------------------------------------------------------------------------------------
// Rust names: drop crate and module paths up to the type ("<tsrs_checker::checker::Checker>::get_type" ->
// "Checker::get_type"), keep one module for free functions ("core::ptr::drop_in_place" -> "ptr::drop_in_place"),
// and drop LLVM clone suffixes (".325", ".llvm.123") and legacy hashes.

const isType = (segment) => /^[A-Z]/.test(segment);

function matchingClose(s, open) {
    let depth = 0;
    for (let i = open; i < s.length; i++) {
        if (s[i] === "<") depth++;
        else if (s[i] === ">" && s[i - 1] !== "-") {
            depth--;
            if (depth === 0) return i;
        }
    }
    return -1;
}

function shortName(name, width = Infinity) {
    // Each run of path prefixes ("a::b::") is followed by the path's last segment, a turbofish or a closure.
    let s = name
        .replace(/::h[0-9a-f]{16}$/, "")
        .replace(/(\.llvm\.\d+|\.\d+)+$/, "")
        .replace(/(?<![\w:])(?:[A-Za-z_]\w*::)+/g, (run, offset, whole) => {
            const segments = run.slice(0, -2).split("::");
            const lastType = segments.findLastIndex(isType);
            if (lastType >= 0) return segments.slice(lastType).join("::") + "::";
            const following = whole.slice(offset + run.length).match(/^[A-Za-z_]\w*/)?.[0];
            if (following && isType(following)) return "";
            return segments.slice(following ? -1 : -2).join("::") + "::";
        });
    // "<Type>::method" (an inherent impl) reads as "Type::method"; keep "<Type as Trait>::method".
    for (let i = s.indexOf("<"); i >= 0; i = s.indexOf("<", i + 1)) {
        if (i > 0 && /[\w:]/.test(s[i - 1])) continue;
        const close = matchingClose(s, i);
        if (close < 0 || !s.startsWith("::", close + 1)) continue;
        const inner = s.slice(i + 1, close);
        let depth = 0,
            qualified = false;
        for (let j = 0; j < inner.length && !qualified; j++) {
            if (inner[j] === "<") depth++;
            else if (inner[j] === ">" && inner[j - 1] !== "-") depth--;
            else if (depth === 0 && inner.startsWith(" as ", j)) qualified = true;
        }
        if (!qualified) s = s.slice(0, i) + inner + s.slice(close + 1);
    }
    if (s.length <= width) return s;
    // Too long: collapse the deepest generic arguments first, then cut the middle.
    for (let depth = 6; depth >= 1 && s.length > width; depth--) s = collapseGenerics(s, depth);
    return s.length <= width
        ? s
        : `${s.slice(0, Math.ceil(width / 3))}…${s.slice(s.length - Math.floor((2 * width) / 3) + 1)}`;
}

function collapseGenerics(s, atDepth) {
    let out = "",
        depth = 0,
        skipping = -1;
    for (let i = 0; i < s.length; i++) {
        const c = s[i];
        const opens = c === "<" && i > 0 && /[\w:]/.test(s[i - 1]);
        const closes = c === ">" && s[i - 1] !== "-";
        if (c === "<") depth++;
        if (skipping < 0) out += c;
        if (opens && depth === atDepth && skipping < 0) {
            out += "…";
            skipping = depth;
        }
        if (closes) {
            if (skipping === depth) {
                out += ">";
                skipping = -1;
            }
            depth--;
        }
    }
    return out;
}

// ---------------------------------------------------------------------------------------------------------------
// Markdown.

function pct(part, whole) {
    if (!whole) return "n/a";
    if (!part) return "0";
    const v = (100 * part) / whole,
        abs = Math.abs(v);
    return `${abs >= 10 ? v.toFixed(1) : abs >= 0.1 ? v.toFixed(2) : v.toFixed(3)}%`;
}

function amount(value, unit) {
    const abs = Math.abs(value);
    if (unit === "ms") return abs >= 100 ? value.toFixed(0) : value.toFixed(1);
    if (unit === "samples" && abs < 1e6) return String(Math.round(value));
    for (const [scale, suffix] of [
        [1e12, "T"],
        [1e9, "G"],
        [1e6, "M"],
        [1e3, "K"],
    ])
        if (abs >= scale) return `${(value / scale).toFixed(2)}${suffix}`;
    return String(Math.round(value));
}

const signed = (text, value) => (value > 0 ? `+${text}` : text);
const code = (text) => `\`${text.replaceAll("`", "'").replaceAll("|", "\\|")}\``;
const unitLabel = (p) => (p.unit === "ms" ? "ms" : p.unit === "events" ? p.metric : "samples");

function table(headers, rows, align) {
    const rule = headers.map((_, i) => (align?.[i] === "r" ? "---:" : "---"));
    return [headers, rule, ...rows].map((r) => `| ${r.join(" | ")} |`).join("\n");
}

function describe(p, a) {
    const threads = a.threads.size;
    const unit = unitLabel(p);
    const amountText =
        p.unit === "ms" ? `${amount(a.sum, "ms")} ms of ${p.metric}` : `${amount(a.sum, p.unit)} ${unit}`;
    return `${p.kind}, ${amountText} in ${threads} thread${threads === 1 ? "" : "s"}`;
}

function filters(options) {
    const parts = [];
    if (options.thread) parts.push(`threads matching \`${options.thread}\``);
    if (options.focus) parts.push(`stacks through \`${options.focus}\`, from its outermost frame down`);
    return parts.length ? `Only ${parts.join("; ")}.\n\n` : "";
}

function summaryMarkdown(a, options) {
    const { p } = a;
    const unit = unitLabel(p);
    const name = (f) => code(options.fullNames ? p.funcs[f].name : shortName(p.funcs[f].name, options.width));
    const neighbour = (n) => (n.startsWith("(") ? n : code(options.fullNames ? n : shortName(n, options.width)));
    let out = `# Profile: ${path.basename(p.file)}\n\n${describe(p, a)}.\n\n${filters(options)}`;
    for (const note of p.notes) out += `${note}\n`;
    if (p.notes.length) out += "\n";
    requireValue(a.sum > 0, "no samples left after filtering");

    const groups = threadGroups(a);
    out += `## Threads\n\n${table(
        ["threads", "count", unit, "share", "busiest thread"],
        groups
            .slice(0, options.top)
            .map((g) => [g.name, g.count, amount(g.weight, p.unit), pct(g.weight, a.sum), amount(g.max, p.unit)]),
        ["l", "r", "r", "r", "r"],
    )}\n\n`;

    const libs = [...a.libs].sort((x, y) => y[1] - x[1]).slice(0, 8);
    if (libs.some(([lib]) => lib !== "unknown"))
        out += `## Libraries (self time)\n\n${table(
            ["library", unit, "share"],
            libs.map(([lib, w]) => [lib, amount(w, p.unit), pct(w, a.sum)]),
            ["l", "r", "r"],
        )}\n\n`;

    const bySelf = ranked(a.self, options.top);
    out += `## Functions by self time\n\nTime spent in the function itself, not in its callees.\n\n${table(
        ["#", "function", `self ${unit}`, "self", "total"],
        bySelf.map((f, i) => [
            i + 1,
            name(f),
            amount(a.self[f], p.unit),
            pct(a.self[f], a.sum),
            pct(a.total[f], a.sum),
        ]),
        ["r", "l", "r", "r", "r"],
    )}\n\n`;

    const byTotal = ranked(a.total, Infinity)
        .filter((f) => !a.passThrough(f))
        .slice(0, options.top);
    out +=
        "## Functions by total time\n\nTime in the function and everything it calls, counted once per stack. " +
        "Functions that pass 98% or more of their time to one callee are left out.\n\n";
    out += `${table(
        ["#", "function", `total ${unit}`, "total", "self"],
        byTotal.map((f, i) => [
            i + 1,
            name(f),
            amount(a.total[f], p.unit),
            pct(a.total[f], a.sum),
            pct(a.self[f], a.sum),
        ]),
        ["r", "l", "r", "r", "r"],
    )}\n\n`;

    if (options.detail > 0) {
        const count = Math.min(options.detail, bySelf.length);
        const which = count === 1 ? "function" : `${count} functions`;
        out += `## Callers and callees\n\nFor the ${which} with the most self time, as shares of the function's total time.\n\n`;
        for (const f of bySelf.slice(0, options.detail)) {
            const { callers, callees } = neighbours(a, f);
            const rows = [];
            for (let i = 0; i < Math.min(options.neighbours, Math.max(callers.length, callees.length)); i++)
                rows.push([
                    callers[i] ? neighbour(callers[i][0]) : "",
                    callers[i] ? pct(callers[i][1], a.total[f]) : "",
                    callees[i] ? neighbour(callees[i][0]) : "",
                    callees[i] ? pct(callees[i][1], a.total[f]) : "",
                ]);
            out += `### ${name(f)}\n\n${pct(a.self[f], a.sum)} self, ${pct(a.total[f], a.sum)} total.\n\n${table(
                ["called from", "share", "calls", "share"],
                rows,
                ["l", "r", "l", "r"],
            )}\n\n`;
        }
    }
    return out.trimEnd() + "\n";
}

function compareMarkdown(base, next, options) {
    requireValue(
        base.p.unit === next.p.unit && base.p.metric === next.p.metric,
        `cannot compare ${base.p.metric} with ${next.p.metric}`,
    );
    requireValue(base.sum > 0 && next.sum > 0, "no samples left after filtering");
    const unit = unitLabel(base.p);
    const label = (n) => code(options.fullNames ? n : shortName(n, options.width));
    let out = `# Profile comparison: ${path.basename(base.p.file)} → ${path.basename(next.p.file)}\n\n`;
    out += `Base: ${describe(base.p, base)}. New: ${describe(next.p, next)}.\n\n${filters(options)}`;
    for (const [which, p] of [
        ["base", base.p],
        ["new", next.p],
    ])
        for (const note of p.notes) out += `${which}: ${note}\n`;
    if (base.p.notes.length || next.p.notes.length) out += "\n";
    out +=
        "Sampled profiles of separate runs differ by noise. " +
        "Judge the change by instruction counts; use this to see where it moved.\n\n";

    const change = (b, n) => [
        amount(b, base.p.unit),
        amount(n, base.p.unit),
        signed(amount(n - b, base.p.unit), n - b),
        signed(pct(n - b, base.sum), n - b),
    ];
    const columns = ["", `base ${unit}`, `new ${unit}`, "change", "of base"];
    out += `${table(columns, [["total", ...change(base.sum, next.sum)]], ["l", "r", "r", "r", "r"])}\n\n`;

    const libNames = new Set([...base.libs.keys(), ...next.libs.keys()]);
    const libRows = [...libNames]
        .map((lib) => [lib, base.libs.get(lib) ?? 0, next.libs.get(lib) ?? 0])
        .sort((x, y) => Math.max(y[1], y[2]) - Math.max(x[1], x[2]))
        .slice(0, 8);
    if (libRows.some(([lib]) => lib !== "unknown"))
        out += `## Libraries (self time)\n\n${table(
            ["library", `base ${unit}`, `new ${unit}`, "change", "of base"],
            libRows.map(([lib, b, n]) => [lib, ...change(b, n)]),
            ["l", "r", "r", "r", "r"],
        )}\n\n`;

    for (const [kind, title, explanation] of [
        ["self", "Self time changes", "Time in the function itself."],
        ["total", "Total time changes", "Time in the function and everything it calls."],
    ]) {
        const byName = new Map();
        // A function that passes 98% of its time to one callee, in every profile it appears in, repeats that callee's
        // change; leave it out of the total-time table.
        const passing = new Map();
        for (const [which, a] of [
            [0, base],
            [1, next],
        ])
            a[kind].forEach((v, f) => {
                if (!v) return;
                const n = a.p.funcs[f].name;
                const entry = byName.get(n) ?? [0, 0];
                entry[which] += v;
                byName.set(n, entry);
                passing.set(n, (passing.get(n) ?? true) && a.passThrough(f));
            });
        const rows = [...byName]
            .filter(([n]) => kind === "self" || !passing.get(n))
            .sort((x, y) => Math.abs(y[1][1] - y[1][0]) - Math.abs(x[1][1] - x[1][0]))
            .slice(0, options.top);
        out += `## ${title}\n\n${explanation} Largest changes first.\n\n${table(
            ["function", `base ${unit}`, `new ${unit}`, "change", "of base"],
            rows.map(([n, [b, v]]) => [label(n), ...change(b, v)]),
            ["l", "r", "r", "r", "r"],
        )}\n\n`;
    }
    return out.trimEnd() + "\n";
}

// One row per function with full names, for scripts.
function tsv(analyses) {
    const names = new Map();
    analyses.forEach((a, which) => {
        a.self.forEach((_, f) => {
            if (!a.self[f] && !a.total[f]) return;
            const { name, lib } = a.p.funcs[f];
            const key = `${name}\t${lib}`;
            const row = names.get(key) ?? new Array(analyses.length * 2).fill(0);
            row[which * 2] += a.self[f];
            row[which * 2 + 1] += a.total[f];
            names.set(key, row);
        });
    });
    const unit = analyses[0].p.unit === "ms" ? "ms" : analyses[0].p.unit;
    const columns =
        analyses.length === 1
            ? [`self_${unit}`, `total_${unit}`]
            : [`base_self_${unit}`, `base_total_${unit}`, `new_self_${unit}`, `new_total_${unit}`];
    const rows = [...names].sort((x, y) => Math.max(...y[1]) - Math.max(...x[1]));
    return (
        [
            ["function", "library", ...columns].join("\t"),
            ...rows.map(([key, values]) => [key, ...values.map((v) => +v.toFixed(3))].join("\t")),
        ].join("\n") + "\n"
    );
}

main(async () => {
    const options = args(USAGE, {
        top: 25,
        detail: 5,
        neighbours: 6,
        width: 110,
        thread: null,
        focus: null,
        syms: null,
        tsv: null,
        out: null,
        "full-names": false,
    });
    options.fullNames = options["full-names"];
    const files = options._;
    requireValue(files.length === 1 || files.length === 2, `expected one profile or two to compare\n\n${USAGE}`);
    requireValue(
        !options.syms || files.length === 1,
        "--syms works with one profile; keep each .syms.json next to its profile",
    );
    const profiles = [];
    for (const file of files) profiles.push(await load(path.resolve(file), options.syms && path.resolve(options.syms)));
    const analyses = profiles.map((p) => aggregate(p, options));
    const markdown =
        analyses.length === 1
            ? summaryMarkdown(analyses[0], options)
            : compareMarkdown(analyses[0], analyses[1], options);
    if (options.tsv) write(path.resolve(options.tsv), tsv(analyses));
    if (options.out) write(path.resolve(options.out), markdown);
    else process.stdout.write(markdown);
});

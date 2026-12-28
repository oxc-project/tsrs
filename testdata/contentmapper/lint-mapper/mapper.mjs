#!/usr/bin/env node
// A content mapper for tsrs-lint's integration tests: TypeScript 7.1 content-mapper protocol (JSON-RPC 2.0 over stdio
// with Content-Length framing). Positions are UTF-8 byte offsets. The virtual text of a file is:
//
// - a synthesized prefix with an unresolved import, a floating promise and a helper `__on`,
// - the original text up to a line `//!supplemental`, mapped verbatim, except that each `$gen` becomes the synthesized
//   call `__gen()`, which no mapping covers, as a framework replaces a name with generated code, and each `$return`
//   becomes the synthesized `throw` (`throw undefined` before a `;`), which no mapping covers, as astro2tsx replaces a
//   top-level `return` of the frontmatter, and each `$value` after a name becomes `.value`, with the `.` unmapped and
//   `value` mapped as one atom to the name, as the Vue mapper adds `.value` to a ref in a template, and each
//   `$camel(a-b)` becomes `aB`, mapped as one atom to `a-b`, as the Vue mapper camelizes a directive name, and each
//   `$ctx.` before a name becomes `__ctx.`, mapped as one atom to the name, as the Vue mapper writes `__VLS_ctx.` in
//   front of a name in a template and maps it to the name,
// - in that text, each NAME of a line `//!unref NAME` becomes `NAME.value`, mapped as one atom to NAME, as
//   `@vue/content-mapper` 4.0.0-alpha.5 writes `NAME.value` for some bindings in a template,
// - in that text, the text from an `&amp;` to the next `)` on its line becomes one atom, with each `&amp;` decoded to
//   `&` and an original range as long as the decoded text, as the Vue mapper maps a `v-if` condition with `&amp;`,
// - for each line `//!on NAME`, the synthesized statement `__on(() => NAME());`, mapped as one atom to NAME, as a
//   framework maps an event handler wrapper to its attribute,
// - for each line `//!handler EXPRESSION`, the synthesized statement `__on(() => { return (EXPRESSION); });`, with
//   EXPRESSION mapped verbatim and the code before and after it mapped as two atoms to `handler`, as the Vue mapper
//   wraps an inline event handler and maps the wrapper to the tag name,
// - for each line `//!twice EXPRESSION`, the synthesized statements `EXPRESSION;` and `EXPRESSION;`, both mapped
//   verbatim to EXPRESSION, as the Vue mapper copies the value of a component `v-model` to a read and a write,
// - for each line `//!slot`, the synthesized statement `__slots['default'];`, with `__slots[`, `'default'` and `]`
//   mapped as three atoms to `slot`, as the Vue mapper writes the default slot of `<slot />` and maps it to the tag,
// - for each line `//!tags OPERATOR NAME`, with OPERATOR `||` or `&&`, the synthesized statement
//   `void (NAME OPERATOR NAME);`, with both NAMEs mapped verbatim to NAME and OPERATOR in no mapping, as the Vue mapper
//   writes a component that has a closing tag as one reference for each tag, joined by a `||` that the user did not
//   write,
// - for each line `//!outlet OBJECT.NAME`, the synthesized statement `__on(OBJECT.NAME);`, with `OBJECT.` mapped as one
//   atom to `OBJECT.NAME`, NAME mapped verbatim, and `__on(` and `);` in no mapping, as the Vue mapper writes
//   `<slot name="NAME" />` as `__VLS_asFunctionalSlot(__VLS_slots.NAME)` and maps `__VLS_slots.` to the attribute,
// - for each line `//!pass EXPRESSION`, the synthesized statement `__on(EXPRESSION);`, with EXPRESSION mapped verbatim
//   and `__on(` and `);` in no mapping, as svelte2tsx writes `<Child on:close={EXPRESSION} />` as
//   `$$_Child0.$on("close", EXPRESSION);`,
// - for each line `//!take NAME`, the synthesized statement `const { NAME: __takeN } = __slots;`, with NAME mapped
//   verbatim and the rest in no mapping, as the Vue mapper writes `<template #NAME>` in a parent component as
//   `const { NAME: __VLS_7 } = __VLS_nonNull(__VLS_3.slots);`,
// - for each line `//!params PATTERN`, the synthesized statement `const [PATTERN] = __params;`, with PATTERN mapped
//   verbatim and the rest in no mapping, as the Vue mapper copies the slot props pattern of
//   `<template #NAME="PATTERN">` into `const [PATTERN] = __VLS_vSlot(...);`,
// - for each line `//!let NAME`, the synthesized statement `const {NAME,} = __slots;`, with NAME mapped verbatim and
//   the rest in no mapping, as svelte2tsx writes `<Child let:NAME>` as `const {NAME,} = $$_Child0.$$slot_def.default;`,
// - for each line `//!call NAME`, the synthesized statement `NAME();`, with `NAME()` mapped as one atom to NAME,
// - for each line `//!ignored-call NAME`, the same statement and an Ignore directive over it, as a framework marks
//   generated code without a verified mapping (the Vue mapper does this for the slots of a component).
//
// A line `//!ignore-next-line` gets an Ignore directive over the virtual text of the next line, as a user directive
// such as Vue's `@vue-ignore` covers the next element. A line `//!ignore-prefix` gets one over the synthesized prefix.
//
// The original text after `//!supplemental` is a supplemental output, mapped verbatim after a synthesized `export {};`.
// A file that contains `//!invalid-mapping` gets a mapping that points outside its original text, which the compiler
// rejects as a failed transform.
import process from 'node:process'

const PREFIX =
  'import "./missing-generated-module";\n' +
  'function __on(cb: () => void): void { cb(); }\n' +
  'async function __gen(): Promise<void> {}\n' +
  '__gen();\n'
const SUPPLEMENTAL_MARKER = '//!supplemental\n'

const bytes = (text) => Buffer.byteLength(text, 'utf8')

function respond(message) {
  const body = Buffer.from(JSON.stringify({ jsonrpc: '2.0', ...message }))
  process.stdout.write(`Content-Length: ${body.length}\r\n\r\n`)
  process.stdout.write(body)
}

function transform(params) {
  const content = params.content
  const split = content.indexOf(SUPPLEMENTAL_MARKER)
  const main = split === -1 ? content : content.slice(0, split)
  let text = PREFIX
  // [virtualStart, virtualLength, originalStart, originalLength, kind] with kind 0 = verbatim, 1 = atom
  const mappings = []
  const unref = [...main.matchAll(/^\/\/!unref (\w+)$/gm)].map((match) => match[1])
  const pattern = new RegExp(
    String.raw`\$gen|\$return|(?<=\w)\$value|\$camel\(([\w-]+)\)|\$ctx\.(?=\w)|&amp;[^)\n]*\)` +
      unref.map((name) => String.raw`|(?<![\w.$])${name}(?!\w)`).join(''),
  )
  for (let at = 0; ; ) {
    const match = pattern.exec(main.slice(at))
    const piece = main.slice(at, match ? at + match.index : main.length)
    if (piece.length) mappings.push([bytes(text), bytes(piece), bytes(main.slice(0, at)), bytes(piece), 0])
    text += piece
    if (!match) break
    if (match[0].startsWith('&amp;')) {
      const decoded = match[0].replaceAll('&amp;', '&')
      mappings.push([bytes(text), bytes(decoded), bytes(main.slice(0, at + match.index)), bytes(decoded), 1])
      text += decoded
      at += match.index + match[0].length
      continue
    }
    if (unref.includes(match[0])) {
      const name = match[0]
      mappings.push([bytes(text), bytes(`${name}.value`), bytes(main.slice(0, at + match.index)), bytes(name), 1])
      text += `${name}.value`
      at += match.index + name.length
      continue
    }
    if (match[1] !== undefined) {
      const name = match[1]
      const camel = name.replace(/-(\w)/g, (_, letter) => letter.toUpperCase())
      const nameStart = bytes(main.slice(0, at + match.index + '$camel('.length))
      mappings.push([bytes(text), bytes(camel), nameStart, bytes(name), 1])
      text += camel
      at += match.index + match[0].length
      continue
    }
    if (match[0] === '$value') {
      const name = /\w+$/.exec(piece)[0]
      const nameStart = bytes(main.slice(0, at + match.index - name.length))
      text += '.'
      mappings.push([bytes(text), bytes('value'), nameStart, bytes(name), 1])
      text += 'value'
      at += match.index + match[0].length
      continue
    }
    at += match.index + match[0].length
    if (match[0] === '$ctx.') {
      const name = /^\w+/.exec(main.slice(at))[0]
      mappings.push([bytes(text), bytes('__ctx.'), bytes(main.slice(0, at)), bytes(name), 1])
      text += '__ctx.'
    } else if (match[0] === '$gen') text += '__gen()'
    else text += main[at] === ';' ? 'throw undefined' : 'throw'
  }
  for (const match of main.matchAll(/^\/\/!on (\w+)$/gm)) {
    const name = match[1]
    const nameStart = bytes(main.slice(0, match.index + '//!on '.length))
    const statement = `__on(() => ${name}());`
    mappings.push([bytes(text), bytes(statement), nameStart, bytes(name), 1])
    text += statement + '\n'
  }
  for (const match of main.matchAll(/^\/\/!handler (.+)$/gm)) {
    const expression = match[1]
    const markerStart = bytes(main.slice(0, match.index + '//!'.length))
    const expressionStart = bytes(main.slice(0, match.index + '//!handler '.length))
    const before = '__on(() => { return ('
    const after = '); });'
    mappings.push([bytes(text), bytes(before), markerStart, bytes('handler'), 1])
    text += before
    mappings.push([bytes(text), bytes(expression), expressionStart, bytes(expression), 0])
    text += expression
    mappings.push([bytes(text), bytes(after), markerStart, bytes('handler'), 1])
    text += after + '\n'
  }
  for (const match of main.matchAll(/^\/\/!twice (.+)$/gm)) {
    const expression = match[1]
    const expressionStart = bytes(main.slice(0, match.index + '//!twice '.length))
    for (let copy = 0; copy < 2; copy++) {
      mappings.push([bytes(text), bytes(expression), expressionStart, bytes(expression), 0])
      text += expression + ';\n'
    }
  }
  for (const match of main.matchAll(/^\/\/!slot$/gm)) {
    const tagStart = bytes(main.slice(0, match.index + '//!'.length))
    for (const part of ['__slots[', "'default'", ']']) {
      mappings.push([bytes(text), bytes(part), tagStart, bytes('slot'), 1])
      text += part
    }
    text += ';\n'
  }
  for (const match of main.matchAll(/^\/\/!tags (\|\||&&) (\w+)$/gm)) {
    const [, operator, name] = match
    const nameStart = bytes(main.slice(0, match.index + `//!tags ${operator} `.length))
    text += 'void ('
    mappings.push([bytes(text), bytes(name), nameStart, bytes(name), 0])
    text += `${name} ${operator} `
    mappings.push([bytes(text), bytes(name), nameStart, bytes(name), 0])
    text += name + ');\n'
  }
  for (const match of main.matchAll(/^\/\/!outlet (\w+)\.(\w+)$/gm)) {
    const [, object, name] = match
    const accessStart = bytes(main.slice(0, match.index + '//!outlet '.length))
    text += '__on('
    mappings.push([bytes(text), bytes(`${object}.`), accessStart, bytes(`${object}.${name}`), 1])
    text += `${object}.`
    mappings.push([bytes(text), bytes(name), accessStart + bytes(`${object}.`), bytes(name), 0])
    text += name + ');\n'
  }
  for (const match of main.matchAll(/^\/\/!pass (.+)$/gm)) {
    const expression = match[1]
    const expressionStart = bytes(main.slice(0, match.index + '//!pass '.length))
    text += '__on('
    mappings.push([bytes(text), bytes(expression), expressionStart, bytes(expression), 0])
    text += expression + ');\n'
  }
  for (const [index, match] of [...main.matchAll(/^\/\/!take (\w+)$/gm)].entries()) {
    const name = match[1]
    const nameStart = bytes(main.slice(0, match.index + '//!take '.length))
    text += 'const { '
    mappings.push([bytes(text), bytes(name), nameStart, bytes(name), 0])
    text += `${name}: __take${index} } = __slots;\n`
  }
  for (const match of main.matchAll(/^\/\/!params (.+)$/gm)) {
    const pattern = match[1]
    const patternStart = bytes(main.slice(0, match.index + '//!params '.length))
    text += 'const ['
    mappings.push([bytes(text), bytes(pattern), patternStart, bytes(pattern), 0])
    text += pattern + '] = __params;\n'
  }
  for (const match of main.matchAll(/^\/\/!let (\w+)$/gm)) {
    const name = match[1]
    const nameStart = bytes(main.slice(0, match.index + '//!let '.length))
    text += 'const {'
    mappings.push([bytes(text), bytes(name), nameStart, bytes(name), 0])
    text += `${name},} = __slots;\n`
  }
  // [originalStart, originalLength, virtualStart, virtualEnd, policy] with policy 0 = ignore
  const directives = []
  for (const match of main.matchAll(/^\/\/!(call|ignored-call) (\w+)$/gm)) {
    const name = match[2]
    const nameStart = bytes(main.slice(0, match.index + `//!${match[1]} `.length))
    const call = `${name}()`
    const start = bytes(text)
    mappings.push([start, bytes(call), nameStart, bytes(name), 1])
    if (match[1] === 'ignored-call') directives.push([0, 0, start, start + bytes(call) + 1, 0])
    text += call + ';\n'
  }
  const toVirtual = (original) => {
    const mapping = mappings.find(
      ([, length, start, , kind]) => kind === 0 && start <= original && original < start + length,
    )
    return mapping[0] + original - mapping[2]
  }
  for (const match of main.matchAll(/^\/\/!ignore-next-line\n(.*)$/gm)) {
    const lineStart = bytes(main.slice(0, match.index + '//!ignore-next-line\n'.length))
    const virtualStart = toVirtual(lineStart)
    const markerStart = bytes(main.slice(0, match.index))
    directives.push([markerStart, bytes('//!ignore-next-line'), virtualStart, virtualStart + bytes(match[1]), 0])
  }
  if (/^\/\/!ignore-prefix$/m.test(main)) directives.push([0, 0, 0, bytes(PREFIX), 0])
  if (content.includes('//!invalid-mapping')) {
    mappings.push([0, 1, bytes(content) + 1, 1, 0])
  }
  const result = { text, extension: '.ts', mappings }
  if (directives.length) result.diagnosticDirectives = { unusedExpectDirectiveDiagnostics: [], directives }
  if (split !== -1) {
    const rest = content.slice(split + SUPPLEMENTAL_MARKER.length)
    const header = 'export {};\n'
    const originalStart = bytes(content.slice(0, split + SUPPLEMENTAL_MARKER.length))
    let supplementalText = header + rest
    const supplementalMappings = [[bytes(header), bytes(rest), originalStart, bytes(rest), 0]]
    for (const match of main.matchAll(/^\/\/!twice (.+)$/gm)) {
      const expression = match[1]
      const expressionStart = bytes(main.slice(0, match.index + '//!twice '.length))
      supplementalMappings.push([bytes(supplementalText), bytes(expression), expressionStart, bytes(expression), 0])
      supplementalText += expression + ';\n'
    }
    result.supplemental = [{ text: supplementalText, extension: '.ts', mappings: supplementalMappings }]
  }
  return result
}

function handle(request) {
  if (request.id === undefined) return
  switch (request.method) {
    case 'initialize':
      respond({ id: request.id, result: { positionEncoding: 'utf-8', diagnosticSource: 'lint' } })
      break
    case 'openProject': {
      // The option `unknownOption` gets an option diagnostic, as a framework rejects an option that it does not know.
      const optionDiagnostics =
        request.params.options?.unknownOption === undefined
          ? []
          : [{ path: ['unknownOption'], messageText: "Unknown option 'unknownOption'.", code: 1 }]
      respond({ id: request.id, result: { optionDiagnostics } })
      break
    }
    case 'closeProject':
      respond({ id: request.id, result: null })
      break
    case 'transform':
      respond({ id: request.id, result: transform(request.params) })
      break
    default:
      respond({ id: request.id, error: { code: -32601, message: `Unknown method: ${request.method}` } })
  }
}

let pending = Buffer.alloc(0)
process.stdin.on('data', (chunk) => {
  pending = Buffer.concat([pending, chunk])
  for (;;) {
    const headerEnd = pending.indexOf('\r\n\r\n')
    if (headerEnd === -1) return
    const match = /Content-Length:\s*(\d+)/i.exec(pending.subarray(0, headerEnd).toString())
    if (!match) throw new Error('missing Content-Length')
    const length = Number(match[1])
    const start = headerEnd + 4
    if (pending.length < start + length) return
    const body = pending.subarray(start, start + length).toString()
    pending = pending.subarray(start + length)
    handle(JSON.parse(body))
  }
})
process.stdin.on('end', () => process.exit(0))

# One Vue template transform for Vite and tsrs

This standalone example uses the published tsrs 7.1.0 CLI, SDK and language server. It runs
on Node.js 24. The local content mapper runs as a subprocess with `--runExternalCode`.
Only run it in a trusted checkout.

```sh
cd examples/vue-content-mapper
npm ci
```

## Separate runtime and check outputs

```sh
npm run build:split
npm run verify:split -- 500
npm run bench -- 6 500 100 2
```

Compare `split-output/App.vue.runtime.ts` (the script Vite passes to Oxc) and
`split-output/App.vue.ts` (the check module tsrs receives). The adjacent JSON
contains the source, mappings and diagnostic directives. `npm run check:split`
regenerates both modules and checks types without writing a new bundle.

1. `compiler.mjs` captures the parsed SFC and passes the original template root to
   Vue's inline compiler. It checks the root identity and counts one transform per
   component. Vue generates the runtime TS and source map.
2. `split.mjs` saves the original directive, attribute and interpolation data before
   Vue lowers expressions and URLs. After runtime code generation it temporarily
   exposes these source expressions and block-relative positions on the same tree.
   The mapper consumes Vue's existing conditional branches and loop nodes. A
   synchronous `finally` restores the compiler view for the cached descriptor.
3. The mapper emits its complete service script. A root identity check guards
   against accidentally parsing a second template. The Vue plugin receives the
   untouched runtime script. This path skips the combined-module emitter and
   formatting projections. Vue and the mapper still analyze script code separately.

`verify:split` compares both TS outputs, span mappings and diagnostic directives
against independent stock runs. The [benchmark](BENCHMARK.md) also exercises
starting tsrs during a build. Only the compiler process sees the AST. The checker
process receives completed snapshots, one per component.

## Original combined module


```sh
npm run build
npm run inspect
npm test
```

The build prints the number of Vue template transforms per component and checks that Vite
and tsrs saw identical TypeScript. Open `samples/App.vue.ts` after inspecting the build.
Compare it with `samples/App.vue.stripped.js` and `samples/App.vue.min.js` to see when Oxc
removes the unused check function. Run `npm run preview` to try the built counter.

The smoke run builds an isolated copy with the stock Vue plugin and the prototype. It compares
the output files byte for byte, including the JS source map. It also exercises branching,
iteration and formatting. The five diagnostics printed at the end are intentional. The run
checks their locations and messages against TypeScript 7.1.2 with the stock Vue mapper.

### How the combined module works

1. `compiler.mjs` captures the Vue SFC tree. `flow.mjs` observes Vue grouping branches and
   loops during its inline template transform. The mapper retains the original expressions.
2. `mapper.mjs` supplies these trees to the Vue mapper and uses the tsrs SDK for script
   analysis. `emit.mjs` puts template checks inside an uncalled function in the real
   `setup()` scope. The render function and the checks share bindings.
3. `run.mjs` gives the module to Vite and saves the text and mappings under `prepared/`.
   The mapper in `bridge/serve.mjs` requires an exact snapshot during the build. The driver
   compares the tsrs transform responses with Vite's script inputs before writing `dist/`.

## Try formatting

Change `count: number` in `src/Counter.vue` to `count:number`. Choose one of the following
commands. Both write changes to the example sources.

- `npm run format:script` requests `textDocument/formatting` from tsrs. It only applies edits
  inside the TypeScript setup blocks. For a changed or unsaved document the bridge runs the
  Vue mapper on the current buffer so offsets refer to that version.
- `npm run format` gives the original Vue files to oxfmt, which parses the full SFC and
  formats scripts, templates and styles together.

`bridge/format.mjs` enables `Formatting` on exact `Verbatim` script spans. When compilation
splits a block, a supplemental module provides the original script with a formatting-only
mapping. Its diagnostics are suppressed. This adds work to the TypeScript program and keeps
the executable module unchanged.

## Scope

The single transform is the production Vue template transform per component. Script parsing,
template analysis and check generation still take place. The experiment depends on private
Vue mapper APIs pinned by the lockfile. It covers the included inline TypeScript setup blocks,
standalone typed `defineProps` and simple structural directives. Component basenames must be
unique. Development uses the stock Vite plugin. SSR, incremental builds, declaration emit
and concurrent snapshot updates are outside this example.

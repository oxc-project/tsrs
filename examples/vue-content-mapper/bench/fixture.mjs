import { cpSync, readFileSync, writeFileSync, symlinkSync } from "node:fs";
import { resolve } from "node:path";

// At two SFCs use the unmodified example. Add distinct parent/child pairs that
// exercise props, refs, events, structural directives, scoped styles and CSS modules.
export function generate(root, size) {
  const file = (name) => resolve(root, "src", name);
  for (const name of ["package.json", "index.html", "tsconfig.json", "tsconfig.stock.json", "src"])
    cpSync(name, resolve(root, name), { recursive: true });
  symlinkSync(resolve("node_modules"), resolve(root, "node_modules"), "dir");
  let main = readFileSync(file("main.ts"), "utf8");
  const app = readFileSync(file("App.vue"), "utf8");
  const counter = readFileSync(file("Counter.vue"), "utf8");
  for (let i = 1; i < size / 2; i++) {
    const parent = app
      .replace("./Counter.vue", "./Counter" + i + ".vue")
      .replace("ref<number>(42)", "ref<number>(" + i + ")")
      .replace("</script>", "const items = [{ id: " + i + ', name: "Item ' + i + '" }];\n</script>')
      .replace(
        "<footer>",
        '<ul v-if="items.length"><li v-for="item in items" :key="item.id">{{ item.name }}</li></ul><p v-else>Empty</p>\n    <footer>',
      );
    writeFileSync(file("App" + i + ".vue"), parent);
    writeFileSync(
      file("Counter" + i + ".vue"),
      counter
        .replace("toFixed(0)", "toFixed(" + (i % 4) + ")")
        .replace("<output ", '<output data-id="' + i + '" '),
    );
    main +=
      "import App" +
      i +
      ' from "./App' +
      i +
      '.vue";\ncreateApp(App' +
      i +
      ').mount(document.createElement("div"));\n';
  }
  writeFileSync(file("main.ts"), main);
}

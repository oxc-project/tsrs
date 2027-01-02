declare const c: boolean;
declare const K: "a";
interface T { [k]: "t"; }
type A = { a: "u"; };
type I = T & { w: 1 };
declare const t: I;
t.a;
const k = mk();
function mk() {
  let x: I | A = null as any;
  if (c) {}
  if ("a" in x) {
    const n: A = x;
    if (c) return K;
    return x ? K : K;
  }
  return K;
}

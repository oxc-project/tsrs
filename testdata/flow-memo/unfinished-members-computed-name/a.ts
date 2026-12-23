declare const c: boolean;
declare const K: "a";
type A = { a: number };
interface T { [k]: string; }
const k = mk();
function mk() {
  let x: T | A = null as any;
  if (c) {}
  if ("a" in x) {
    const n: number = x.a;
    if (c) return K;
    return x ? K : K;
  }
  return K;
}

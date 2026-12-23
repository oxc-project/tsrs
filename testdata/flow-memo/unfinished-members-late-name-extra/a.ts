declare const c: boolean;
declare const A_KEY: "a";
type A = { a: number };
interface T { [k]: string; }
declare const trigger: T;
trigger.a;

const k = makeKey();

function makeKey() {
  let x: T | A = null as any;
  if (c) {}
  if (!("a" in x)) {
    const z: never = x;
    if (c) return A_KEY;
    return x ? A_KEY : A_KEY;
  }
  return A_KEY;
}

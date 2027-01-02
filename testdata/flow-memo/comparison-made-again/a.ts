declare const K0: "a";
interface T1 { [k1]?: "y"; a: "x"; }
type A1 = { d_1: string | number; };
declare const t1: T1, a1: A1, o1: T1 | A1;
declare function both<V>(x: V, y: V): V;
declare function isA1(x: any): x is A1;
const k1 = mk1();
const one = a1 as T1;
function mk1() {
  let x: T1 | A1 = null as any;
  if (x === t1) {
    const n: number = both(x, a1);
    if (!("b" in x)) {
      if (isA1(x)) {
        x = o1;
      }
    }
  }
  return (x.a, K0);
}

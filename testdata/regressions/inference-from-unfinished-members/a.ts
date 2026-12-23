declare const K: "a";
interface L { q: 1; r: 2 }
interface S { q: 1 }
interface T { [k]: S; p0: L; p1: L; p2: L; p3: L; p4: L; p5: L; p6: L; p7: L; p8: L; p9: L; p10: L; p11: L; p12: L; p13: L; p14: L; p15: L; p16: L; p17: L; p18: L; p19: L; }
declare function inf<V>(x: { a?: V; p0: V; p1: V; p2: V; p3: V; p4: V; p5: V; p6: V; p7: V; p8: V; p9: V; p10: V; p11: V; p12: V; p13: V; p14: V; p15: V; p16: V; p17: V; p18: V; p19: V; }): V;
declare const t: T;
t.a;
const k = makeKey();
function makeKey() {
  return inf(t) && inf(t) ? K : K;
}
const later = inf(t);
const n: never = later;

// Regression for intersection never-reduction property order: a conflicting private property must reduce the
// intersection to never before reading later inferred properties that depend on the intersection.

declare function take(x: string): number;

class A2 { private p = 1; x = g2(); }
class B2 { private p = 1; x = 5; }
declare const v2: A2 & B2;
function g2() { return take(v2); }
export const n2: number = new A2().x;

class A3 { private p = 1; x = g3(); }
class B3 { private p = 1; x = 5; }
declare const v3: A3 & B3 & { z: 1 };
function g3() { return take(v3); }
export const n3: number = new A3().x;

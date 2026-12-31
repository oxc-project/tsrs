// Regression for intersection never-reduction when constituents inherit the same property symbol whose type is
// inferred through the intersection: reading that shared symbol's type early produces false TS7022/TS7023.

class Base2 { x = f2(); }
class A2 extends Base2 { a = 1; }
class B2 extends Base2 { b = ""; }
declare const v2: A2 & B2;
function f2() { return v2.a; }
export const n2: number = new Base2().x;

class BaseLazy { x = fLazy(); }
class ALazy<T> extends BaseLazy { a!: T; }
class BLazy<T> extends BaseLazy { b!: T; }
declare const vLazy: ALazy<number> & BLazy<string>;
function fLazy() { return vLazy.a; }
export const nLazy: number = new BaseLazy().x;

class Base3 { x = f3(); }
class A3 extends Base3 { a = 1; }
class B3 extends Base3 { b = ""; }
interface C3 { c: boolean; }
declare const v3: A3 & B3 & C3;
function f3() { return v3.a; }
export const n3: number = new Base3().x;

class BaseGetter { get x() { return fGetter(); } }
class AGetter extends BaseGetter { a = 1; }
class BGetter extends BaseGetter { b = ""; }
type TagGetter = { tag?: string };
declare const vGetter: AGetter & BGetter & TagGetter;
function fGetter() { return vGetter.a; }
export const nGetter: number = new BaseGetter().x;

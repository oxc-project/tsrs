// An interface extending an alias of a mapped type over a fixed object type, intersected with a function type, as
// vitest's `Assertion<T> extends VitestAssertion<Chai.Assertion, T>`: each type argument gets a base type whose
// members tsrs builds only when they are read (its member layout repeats the first instantiation's).
interface Chain {
  to: Chain;
  be: Chain;
  readonly deep: Chain;
  ok?: boolean;
  length: number;
  equal(value: unknown): void;
  [Symbol.iterator](): Iterator<string>;
}
type Wrapped<A, T> = {
  [K in keyof A]: A[K] extends Chain ? Assertion<T> : A[K] extends (...args: any[]) => any ? A[K] : Wrapped<A[K], T>;
} & ((type: string, message?: string) => Assertion);
interface Matchers<T> {
  toBe(expected: T): void;
  toEqual<E>(expected: E): void;
}
type Promisify<O> = {
  [K in keyof O]: O[K] extends (...args: infer A) => infer R ? Promisify<O[K]> & ((...args: A) => Promise<R>) : O[K];
};
interface Assertion<T = any> extends Wrapped<Chain, T>, Matchers<T> {
  not: Assertion<T>;
  resolves: Promisify<Assertion<T>>;
}
declare function expect<T>(actual: T): Assertion<T>;

expect(1).toBe("a");
expect({ a: 1 }).toEqual({ a: 2 });
expect("s").to.be.equal(1);
const n: string = expect(true).length;
const ok: boolean = expect(2).ok;
const deep: string = expect(3).deep;
const notDeep: Assertion<number> = expect("x").not.to;
type Keys = keyof Assertion<symbol>;
const key: Keys = "nope";
expect([1]).resolves.toBe(2);
expect(null).resolves.to.equal(1);
const wrapped: Wrapped<Chain, Date> = expect(new Date());
const fromWrapped: Assertion<RegExp> = wrapped;
const iter: Iterator<number> = expect(undefined)[Symbol.iterator]();
for (const k in expect(Symbol())) {
  const s: number = k;
}
const call: number = expect(0)("type");
const keyUnion: 1 = null! as Extract<keyof Assertion<boolean>, string>;
const valueUnion: 1 = null! as Wrapped<Chain, 1>[Exclude<keyof Chain, "equal" | typeof Symbol.iterator>];

// vitest 5: the function half of the intersection returns the instantiated assertion, so it is new for every type
// argument too.
type Wrapped5<A, R extends void | Promise<void>, T> = {
  [K in keyof A]: A[K] extends Chain ? Assertion5<R, T> : A[K] extends (...args: any[]) => any ? A[K] : Wrapped5<A[K], R, T>;
} & ((type: string, message?: string) => Assertion5<R, T>);
interface Matchers5<R, T> {
  toBe(expected: T): R;
}
interface Assertion5<R extends void | Promise<void> = void, T = unknown> extends Wrapped5<Chain, R, T>, Matchers5<R, T> {
  not: Assertion5<R, T>;
}
declare function expect5<T>(actual: T): Assertion5<void, T>;
expect5(1).toBe("a");
expect5("s").not.to.be.equal(1);
const call5: number = expect5(true)("type");
const deep5: string = expect5(3).deep;
const keys5: 1 = null! as Extract<keyof Assertion5<void, bigint>, string>;
const from5: Assertion5<void, string> = expect5(1);

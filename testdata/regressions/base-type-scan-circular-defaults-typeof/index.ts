type Foo<T = Foo, U = Foo> = T & U;
interface A extends Foo {}
declare const x: typeof x & typeof x;
type X = typeof x;
interface C extends X {}
export {};

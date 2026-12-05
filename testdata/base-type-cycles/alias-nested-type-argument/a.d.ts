type Id<T> = T;
type Wrap<T> = Id<T> & {};
interface A extends Wrap<B> { a: "fromA"; }

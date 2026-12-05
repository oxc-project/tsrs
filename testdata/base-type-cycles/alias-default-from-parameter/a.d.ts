type Pass<T, U = T> = U;
interface A extends Pass<B> { a: "fromA"; }

type ObjectOnly<T> = T extends object ? T : never;
interface A extends ObjectOnly<B> { a: "fromA"; }

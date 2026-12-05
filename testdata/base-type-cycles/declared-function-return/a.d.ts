declare function makeB(): B;
interface A extends ReturnType<typeof makeB> { a: "fromA"; }

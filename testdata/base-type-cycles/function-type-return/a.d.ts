type MakeB = () => B;
interface A extends ReturnType<MakeB> { a: "fromA"; }

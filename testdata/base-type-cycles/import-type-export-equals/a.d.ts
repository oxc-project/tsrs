type BAlias = import("./b");
interface A extends BAlias { a: "fromA"; }
export = A;

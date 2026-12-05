declare module "m-a" {
    import type { B } from "m-b";
    export interface A extends B { a: "fromA"; }
}
declare module "m-b" {
    import type { A } from "m-a";
    export interface B extends A { b: "fromB"; }
}

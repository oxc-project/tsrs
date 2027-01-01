export {};

interface Base<T> {
    readonly tag: T;
    self(): this;
}
interface Label {
    label: string;
    current(): this;
}
interface Left<T> extends Base<T>, Label { value: T }
interface Right<T> extends Base<T>, Label { value: T }
interface Third<T> extends Base<T>, Label { value: T }

declare const repeated: Left<1> | Left<2> | Left<3>;
declare const first: Left<1> | Right<2>;
declare const second: Left<3> | Right<4>;
declare const many: Left<1> | Right<2> | Third<3> | Left<4>;
const ok: [1 | 2 | 3, 1 | 2, 3 | 4, 1 | 2 | 3 | 4] = [
    repeated.self().value,
    first.current().value,
    second.self().current().value,
    many.current().self().value,
];
const wrong: 1 = first.self().value;
const another: 2 = second.current().value;
const missing: 1 | 2 | 3 = many.self().value;
many.current().tag = 4;

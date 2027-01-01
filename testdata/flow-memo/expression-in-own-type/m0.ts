// The initializer of `x3` calls `x10`, whose body asks for the type of `x3`.
import { lazy } from "./lib";
import * as m2 from "./m2";
export let x3 = lazy(() => {
    return { a: { a: { a: m2.x10() } } };
});

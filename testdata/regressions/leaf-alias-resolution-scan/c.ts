// Resolving the `export =` alias checks the class expression while that resolution is in progress. Its error prints
// `{ inner: Q; }`, which runs the scan over every module again, re-entrantly: the fallback loop that does not use the
// module export index, so it passes over the freed leaf.test.ts. Asking this module again inside that loop re-enters
// the alias resolution, which reports TS2303 here, as tsgo does.
import { P } from "./p";
import { getQ } from "./m";

export = class implements P {
    a = { inner: getQ() };
};

declare const someB: B;
type BOfValue = typeof someB;
interface A extends BOfValue { a: "fromA"; }

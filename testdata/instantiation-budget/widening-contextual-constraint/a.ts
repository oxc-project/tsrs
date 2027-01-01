// Checking the array literal widens each element for its contextual type. The `any` element cannot widen, but
// isLiteralOfContextualType still computes the base constraint of its contextual type (an element of the generic
// tuple [C, ...Cs]), which resolves the members of Array<Column<N>> and instantiates its index signature.
declare const column: any;
key({ columns: [column, column] });

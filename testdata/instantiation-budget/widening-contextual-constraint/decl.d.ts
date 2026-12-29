// Skipped by skipLibCheck, so nothing resolves Array<Column<N>> before the call in a.ts.
interface Column<N extends string> { tableName: N }
declare function key<N extends string, C extends Column<N>, Cs extends Column<N>[]>(config: { columns: [C, ...Cs] }): void;

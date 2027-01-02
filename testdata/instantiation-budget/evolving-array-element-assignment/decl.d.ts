// Skipped by skipLibCheck, so nothing reduces EntityKey<T> before the assignment in a.ts.
type CleanKeys<T, K extends keyof T> = T[K] & {} extends Function ? never : K extends symbol ? never : K;
type EntityKey<T> = string & { [K in keyof T]-?: CleanKeys<T, K> extends never ? never : K }[keyof T];
interface Property<T> { name: EntityKey<T> }

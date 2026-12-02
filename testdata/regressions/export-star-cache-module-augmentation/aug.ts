// Resolving the augmentation of ./outer walks its export * chain before the ./leaf augmentation below adds
// Added; a barrel cached during that walk would hide Added from ./barrel.
export {};
declare module "./outer" {
  interface Existing {
    first: string;
  }
}
declare module "./leaf" {
  interface Added {
    value: number;
  }
}

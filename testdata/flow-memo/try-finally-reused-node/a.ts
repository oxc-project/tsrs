// The walk from `switch (x)` gets the type of the inner `try` statement's start under a reduce label, and reuses it on
// the path through the outer `catch`. Memo entries must not keep that type for later walks.
declare const c: boolean;

function f(x: string | number | boolean | null | undefined, y: typeof x) {
  x = true;
  try {
    try {
      x = undefined;
    } finally {
      try {
        if (c) {
        }
      } catch {
        x;
      }
      y = x;
    }
  } catch {}
  switch (x) {
    case 1:
      if (c) "";
  }
}

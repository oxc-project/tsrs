// The walk from the last read of `x` meets the `finally` block twice: through the `break`, and through the block's
// end, where only the normal exit of the `try` block counts. Go reuses the types that the first visit got.
declare const c: boolean;

function assigned() {
  let x: string | number | boolean = "";
  out: {
    try {
      x = true;
      x = 1;
    } finally {
      if (typeof x === "string") {
        if (c) {
        }
        x;
        break out;
      }
    }
  }
  const n: string | number = x;
}

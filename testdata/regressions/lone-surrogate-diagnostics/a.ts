declare const o: {};
o["\uD800"];
o["\uD800\uDBFF"];
o["\uDC00x\uD800"];
o["\uFFFD"];
o["\uFDD0\uFDE0\uFDE0"];
o["\uFDD0\uFDD0"];
class C { static "\uD800" = 1 }
new C()["\uD800"];
const upper: Uppercase<"x\uD800-\uFDD0\uFDE0\uFDE0"> = "X\uD800-﷐﷠﷠";
const lower: Lowercase<"X\uD800-﷐﷠﷠"> = "x\uD800-\uFDD0\uFDE0\uFDE0";
const pair: `${"\uD83D"}${"\uDE00"}` = "😀";

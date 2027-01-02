import * as s from "./shared";

// Reads every shared const inside a call, starting at a different one in each file.
s.use([
  s.Id0, s.Id1, s.Id2, s.Id3, s.Id4, s.Id5, s.Id6, s.Id7,
  s.Id8, s.Id9, s.Id10, s.Id11, s.Id12, s.Id13, s.Id14, s.Id15,
  s.Id16, s.Id17, s.Id18, s.Id19, s.Id20, s.Id21, s.Id22, s.Id23,
  s.Id24, s.Id25, s.Id26, s.Id27, s.Id28, s.Id29, s.Id30, s.Id31,
  s.Id32, s.Id33, s.Id34, s.Id35, s.Id36, s.Id37, s.Id38, s.Id39,
]);

// Prints some of the types.
s.use<"z">(s.Id0);
s.use<"z">(s.Id1);
s.use<"z">(s.Id2);
s.use<"z">(s.Id3);
s.use<"z">(s.Id4);

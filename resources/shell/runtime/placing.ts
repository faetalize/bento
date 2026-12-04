// What the shell's own files are compiled against: bento's API as every file has it, but the
// components they make are said to be the shell's placements, for bento's settings to list. bento
// compiles the shell's file with this in place of `bento`, so nothing in the shell changes.

export * from "./bento";
export { __placingComponent as createComponent } from "./bento";

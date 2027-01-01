import { type ThinList, type ThinTarget as Target } from "./thin.js";
/** A user's guess on a list (thinOptimistic.ts keeps its edit, D-34). */
declare let listGuess: ((t: Target, view: any[], rows: any[], committed: any[], carried: boolean) => void) | null;
export declare const onListGuess: (fn: typeof listGuess) => void;
export declare const thinList: ThinList;
export {};

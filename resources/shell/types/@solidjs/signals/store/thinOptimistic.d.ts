import type { Store } from "./types.js";
export declare function createThinOptimisticStore<T extends object = {}>(first: any, second?: any, third?: any): [Store<T>, (fn: (draft: T) => T | void) => void];

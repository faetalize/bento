import { type Transaction } from "./scheduler.js";
import type { Computed, Signal } from "./types.js";
/** A guess its lane has not revealed yet (F-6). The one value a node has
 * beside its two slots; it moves to `_value` at the reveal (lanes.ts
 * `reveal`). */
export declare const covers: WeakMap<Signal<any>, unknown>;
/** A lane node's latest value. A guess: the one waiting for its reveal,
 * else the one on screen. A derivation: its staging under the lane, else
 * what the screen shows; NOT_PENDING for a node with neither (D-22). */
export declare function latestOf(el: Signal<any> | Computed<any>): unknown;
/** What a guess shows over: the screen's value until its reveal, the
 * hold's pending value after (F-11). */
export declare function covered(n: Signal<any> | Computed<any>): unknown;
/** What the guess's hold will commit: a truth landed beneath it, else the
 * value it reverts to (F-11, D-34). */
export declare function underOf(n: Signal<any> | Computed<any>): unknown;
/** A truth has landed beneath a guess since it was made (D-34): its pending
 * value is that truth, not the value it reverts to. */
export declare function landed(n: Signal<any> | Computed<any>): boolean;
/** Truth readers (`until`, `refresh`; CONFIG_AUTHORITATIVE) — pay-for-use:
 * the first one installs these on GlobalQueue (signals.ts `watch`).
 *
 * A truth reader's read of a lane node: the lane's value when it is the
 * truth (#3943), else the truth beneath a guess. */
export declare function truthRead(el: Signal<any> | Computed<any>): unknown;
/** A guess confirmed: its lane's truth readers re-read — of the lane's
 * derivations too, which may be the truth now (#3943). */
export declare function truthConfirmed(l: Transaction): void;

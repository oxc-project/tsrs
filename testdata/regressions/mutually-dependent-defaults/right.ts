import type { Left } from './left';
export interface Right<U = Left> { right: U }
export declare const right: Right;

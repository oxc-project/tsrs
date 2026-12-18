import type { Right } from './right';
export interface Left<T = Right> { left: T }
export declare const left: Left;

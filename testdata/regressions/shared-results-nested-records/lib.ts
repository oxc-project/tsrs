export interface Member { badges: string[] }
export interface Team { members: Record<string, Member> }
export interface Office { teams: Record<string, Team> }
export interface Company { offices: Record<string, Office> }

export interface MemberRow { badges: string }
export interface TeamRow { members: Record<string, MemberRow> }
export interface OfficeRow { teams: Record<string, TeamRow> }
export interface CompanyRow { offices: Record<string, OfficeRow> }

export declare function names<T>(items: Record<string, T>): string[];

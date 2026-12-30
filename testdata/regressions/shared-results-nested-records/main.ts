import type { Company, CompanyRow } from "./lib";
import { total } from "./shared";
export const size = total;
export const toRow = (company: Company): CompanyRow => company;

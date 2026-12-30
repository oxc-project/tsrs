import { names, type Company, type CompanyRow, type Office, type OfficeRow, type Team, type TeamRow } from "./lib";
declare const team: Team, office: Office, company: Company;
declare const teamRow: TeamRow, officeRow: OfficeRow, companyRow: CompanyRow;
const inTeam = names(team.members).length + names(teamRow.members).length;
const inOffice = names(office.teams).length + names(officeRow.teams).length;
const inCompany = names(company.offices).length + names(companyRow.offices).length;
export const total = inTeam + inOffice + inCompany;

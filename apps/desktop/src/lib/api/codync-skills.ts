import { agentFetch, throwAgentError } from "./http";

export type CodyncImportResult = {
  resource: {
    id: string;
    type: string;
    name: string;
    description: string;
    origin_kind: string;
    origin_ref: string;
    source: string;
  };
  profile: string | null;
};

/** Copies a detected Codync skill into the library and, when named, onto a profile. */
export async function importCodyncSkill(
  baseUrl: string,
  token: string | null,
  input: { id: string; profile?: string },
): Promise<CodyncImportResult> {
  const response = await agentFetch(baseUrl, token, "/v1/library/codync/import", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(input),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not import the Codync skill");
  }
  return (await response.json()) as CodyncImportResult;
}

/** Folder id of a live Library row that is still only in Codync. */
export function liveCodyncSkillId(resource: { id: string }): string | null {
  return resource.id.startsWith("codync:") ? resource.id.slice("codync:".length) : null;
}

import { isMapioTab, type AssistantAction } from "./assistantActions.ts";
export interface ProposalState { profileRevision: number; targetRevision: number; target: string | null; raw: boolean; jobId: string | null; resultIds: number[] }
export interface Proposal { id: string; action: AssistantAction; snapshot: ProposalState; consumed: boolean }

function allowed(action: AssistantAction, state: ProposalState): boolean {
  switch (action.kind) {
    case "propose_profile": return action.base_revision === state.profileRevision && !state.jobId;
    case "request_start": return !!state.target && state.target !== "ALL" && !state.raw && !state.jobId;
    case "request_stop": return !!state.jobId && action.job_id === state.jobId;
    case "select_result": return state.resultIds.includes(action.result_id);
    case "navigate_tab": return isMapioTab(action.tab);
  }
}
export function createProposal(action: AssistantAction, id: string, state: ProposalState): Proposal | null {
  if (!id || !allowed(action, state)) return null;
  return { id, action, snapshot: { ...state, resultIds: [...state.resultIds] }, consumed: false };
}
export function approveProposal(proposal: Proposal | null, state: ProposalState): AssistantAction | null {
  if (!proposal || proposal.consumed) return null;
  proposal.consumed = true;
  if (proposal.snapshot.profileRevision !== state.profileRevision || proposal.snapshot.targetRevision !== state.targetRevision || proposal.snapshot.target !== state.target ||
      proposal.snapshot.raw !== state.raw || proposal.snapshot.jobId !== state.jobId || !allowed(proposal.action, state)) return null;
  return proposal.action;
}

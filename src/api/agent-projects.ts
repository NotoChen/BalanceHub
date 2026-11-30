import { Channel, invoke } from "./transport.ts";
import type {
  AgentProjectProgress,
  AgentProjectReport,
  AgentProjectReportRequest,
} from "../stores/agent-project-types";
import type {
  AgentProjectPreferenceUpdateRequest,
  AgentProjectPreferences,
} from "../stores/agent-project-preference-types";

export function getAgentProjects(
  request: AgentProjectReportRequest,
  onProgress?: (progress: AgentProjectProgress) => void,
) {
  const progress = new Channel<AgentProjectProgress>();
  if (onProgress) progress.onmessage = onProgress;
  return invoke<AgentProjectReport>("get_agent_projects", {
    request,
    progress,
  });
}

export function getAgentProjectPreferences() {
  return invoke<AgentProjectPreferences>("get_agent_project_preferences");
}

export function updateAgentProjectPreference(
  request: AgentProjectPreferenceUpdateRequest,
) {
  return invoke<AgentProjectPreferences>("update_agent_project_preference", {
    request,
  });
}

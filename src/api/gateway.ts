import { invoke } from "./transport.ts";
import type {
  GatewayAnalytics,
  GatewayConfig,
  GatewayHealthProbeResult,
  GatewayRequestRecord,
  GatewayRoutePreview,
  GatewayRouteTestResult,
  GatewayRoutingGroup,
  GatewayStatus,
} from "../stores/provider-types";

/** 桌面端与无界面服务端均通过同一网关命令层提供完整管控能力。 */
export function isGatewayAvailable(): boolean {
  return true;
}

export function getGatewayStatus(): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("get_gateway_status");
}

export function startGateway(): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("start_gateway");
}

export function stopGateway(): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("stop_gateway");
}

export function saveGatewayConfig(config: GatewayConfig): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("save_gateway_config", { config });
}

export function regenerateGatewayApiKey(): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("regenerate_gateway_api_key");
}

export function listGatewayLogs(limit = 100): Promise<GatewayRequestRecord[]> {
  return invoke<GatewayRequestRecord[]>("list_gateway_logs", { limit });
}

export function clearGatewayLogs(): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("clear_gateway_logs");
}

export function getGatewayAnalytics(windowHours?: number | null): Promise<GatewayAnalytics> {
  return invoke<GatewayAnalytics>("get_gateway_analytics", {
    windowHours: windowHours ?? null,
  });
}

export function clearGatewayCooldowns(): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("clear_gateway_cooldowns");
}

export function clearGatewayProviderCooldown(providerId: string): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("clear_gateway_provider_cooldown", { providerId });
}

export function previewGatewayRoute(
  model: string,
  protocol = "anthropicMessages",
): Promise<GatewayRoutePreview> {
  return invoke<GatewayRoutePreview>("preview_gateway_route", {
    model,
    protocol,
  });
}

export function testGatewayRoute(
  model: string,
  protocol = "anthropicMessages",
  groupId?: string | null,
): Promise<GatewayRouteTestResult> {
  return invoke<GatewayRouteTestResult>("test_gateway_route", {
    model,
    protocol,
    groupId: groupId ?? null,
  });
}

export function probeGatewayHealth(): Promise<GatewayHealthProbeResult> {
  return invoke<GatewayHealthProbeResult>("probe_gateway_health");
}

export function recommendGatewayGroups(): Promise<GatewayRoutingGroup[]> {
  return invoke<GatewayRoutingGroup[]>("recommend_gateway_groups");
}

import { invoke, isWebHost } from "./transport.ts";
import type {
  GatewayConfig,
  GatewayRequestRecord,
  GatewayStatus,
} from "../stores/provider-types";

export function isGatewayAvailable(): boolean {
  return !isWebHost;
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

export function clearGatewayCooldowns(): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("clear_gateway_cooldowns");
}

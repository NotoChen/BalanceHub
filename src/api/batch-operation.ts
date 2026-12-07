import { invoke, type Channel } from "./transport.ts";
import type { Provider } from "../stores/providers";

export type ProviderBatchOperation = "refresh";
export type ProviderBatchStatus =
  "pending" | "running" | "success" | "failed" | "skipped";

export interface ProviderBatchDetails {
  username: string;
  userId: string;
  available: number;
  used: number;
  known: boolean;
  totalKnown: boolean;
  quotaDisplayType: string;
  currencySymbol: string;
  unlimited: boolean;
  modelCount: number;
  lastSyncedAt?: string | null;
  lastCheckedInAt?: string | null;
  lastCheckInUser: string;
  quotaDelta?: number | null;
}

export interface ProviderBatchProgressItem {
  providerId: string;
  name: string;
  baseUrl: string;
  status: ProviderBatchStatus;
  message: string;
  details?: ProviderBatchDetails | null;
}

export interface ProviderBatchSummary {
  total: number;
  completed: number;
  success: number;
  failed: number;
  skipped: number;
}

export type ProviderBatchProgressEvent =
  | {
      event: "queued";
      data: {
        operation: ProviderBatchOperation;
        reason: string;
      };
    }
  | {
      event: "started";
      data: {
        operation: ProviderBatchOperation;
        total: number;
        items: ProviderBatchProgressItem[];
      };
    }
  | {
      event: "providerStarted";
      data: {
        operation: ProviderBatchOperation;
        item: ProviderBatchProgressItem;
      };
    }
  | {
      event: "providerFinished";
      data: {
        operation: ProviderBatchOperation;
        item: ProviderBatchProgressItem;
        provider: Provider | null;
      };
    }
  | {
      event: "completed";
      data: {
        operation: ProviderBatchOperation;
        summary: ProviderBatchSummary;
      };
    };

export interface BatchOperationResult {
  updatedProviders: Provider[];
  items: ProviderBatchProgressItem[];
}

export function refreshAllProvidersWithProgress(
  onEvent: Channel<ProviderBatchProgressEvent>,
  ids?: string[],
) {
  return invoke<BatchOperationResult>("refresh_all_providers_with_progress", {
    onEvent,
    ...(ids && ids.length > 0 ? { ids } : {}),
  });
}

/// 停止启动新的站点刷新；已经在途的请求会收尾并返回最终结果。
export function cancelProviderRefresh() {
  return invoke<null>("cancel_provider_refresh");
}

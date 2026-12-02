import type { AddPoolAccountRequest } from "../generated/AddPoolAccountRequest";
import type { CreatePoolRequest } from "../generated/CreatePoolRequest";
import type { DetectHostSubscriptionsResponse } from "../generated/DetectHostSubscriptionsResponse";
import type { ImportSubscriptionsRequest } from "../generated/ImportSubscriptionsRequest";
import type { ImportSubscriptionsResponse } from "../generated/ImportSubscriptionsResponse";
import type { ListPoolsResponse } from "../generated/ListPoolsResponse";
import type { SubscriptionPoolDetail } from "../generated/SubscriptionPoolDetail";
import type { UpdatePoolAccountRequest } from "../generated/UpdatePoolAccountRequest";
import type { UpdatePoolRequest } from "../generated/UpdatePoolRequest";

export type {
  AddPoolAccountRequest,
  CreatePoolRequest,
  DetectHostSubscriptionsResponse,
  ImportSubscriptionsRequest,
  ImportSubscriptionsResponse,
  ListPoolsResponse,
  SubscriptionPoolDetail,
  UpdatePoolAccountRequest,
  UpdatePoolRequest,
};

const id = encodeURIComponent;
const json = (method: string, body?: unknown): RequestInit =>
  body === undefined ? { method } : { method, body: JSON.stringify(body) };

export class PoolsClient {
  constructor(readonly request: <T>(path: string, init?: RequestInit) => Promise<T>) {}

  list(signal?: AbortSignal): Promise<ListPoolsResponse> {
    return this.request<ListPoolsResponse>("/pools", { signal });
  }

  detectLocal(signal?: AbortSignal): Promise<DetectHostSubscriptionsResponse> {
    return this.request<DetectHostSubscriptionsResponse>("/pools/detect-local", { signal });
  }

  importSubscriptions(body: ImportSubscriptionsRequest): Promise<ImportSubscriptionsResponse> {
    return this.request<ImportSubscriptionsResponse>("/pools/import", json("POST", body));
  }

  createPool(body: CreatePoolRequest): Promise<SubscriptionPoolDetail> {
    return this.request<SubscriptionPoolDetail>("/pools", json("POST", body));
  }

  updatePool(poolId: string, body: UpdatePoolRequest): Promise<SubscriptionPoolDetail> {
    return this.request<SubscriptionPoolDetail>(`/pools/${id(poolId)}`, json("PATCH", body));
  }

  deletePool(poolId: string): Promise<void> {
    return this.request<void>(`/pools/${id(poolId)}`, { method: "DELETE" });
  }

  addAccount(poolId: string, body: AddPoolAccountRequest): Promise<SubscriptionPoolDetail> {
    return this.request<SubscriptionPoolDetail>(
      `/pools/${id(poolId)}/accounts`,
      json("POST", body),
    );
  }

  updateAccount(
    poolId: string,
    accountId: string,
    body: UpdatePoolAccountRequest,
  ): Promise<SubscriptionPoolDetail> {
    return this.request<SubscriptionPoolDetail>(
      `/pools/${id(poolId)}/accounts/${id(accountId)}`,
      json("PATCH", body),
    );
  }

  deleteAccount(poolId: string, accountId: string): Promise<void> {
    return this.request<void>(`/pools/${id(poolId)}/accounts/${id(accountId)}`, {
      method: "DELETE",
    });
  }

  reorderAccounts(poolId: string, accountIds: string[]): Promise<SubscriptionPoolDetail> {
    return this.request<SubscriptionPoolDetail>(
      `/pools/${id(poolId)}/order`,
      json("PUT", { account_ids: accountIds }),
    );
  }

  resetAccount(poolId: string, accountId: string): Promise<SubscriptionPoolDetail> {
    return this.request<SubscriptionPoolDetail>(
      `/pools/${id(poolId)}/accounts/${id(accountId)}/reset`,
      json("POST"),
    );
  }

  switchAway(poolId: string, accountId: string): Promise<SubscriptionPoolDetail> {
    return this.request<SubscriptionPoolDetail>(
      `/pools/${id(poolId)}/accounts/${id(accountId)}/switch-away`,
      json("POST"),
    );
  }
}

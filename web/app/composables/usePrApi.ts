import type {
  AnalyticsResponse,
  ChecksResponse,
  MeResponse,
  OkResponse,
  PrDetailResponse,
  PrListResponse,
  PrQueryParams,
  PrView,
  ScopeItem,
  SyncStatusEvent,
  TimelinePage,
  UpdateScopeRequest,
} from '~/types/api'

const API_BASE = '/api/v1'

interface ApiOptions {
  method?: 'GET' | 'POST' | 'PATCH'
  query?: object
  body?: object
  signal?: AbortSignal
}

// P0 serves synthetic data on loopback only; P1 will enforce HttpOnly session cookies. No tokens exist in JS.
async function request<T>(path: string, options: ApiOptions = {}): Promise<T> {
  const response = await $fetch(`${API_BASE}${path}`, {
    method: options.method ?? 'GET',
    query: options.query as Record<string, unknown> | undefined,
    body: options.body as Record<string, unknown> | undefined,
    signal: options.signal,
    cache: 'no-store',
    credentials: 'same-origin',
    retry: 0,
  })
  return response as T
}

const prPath = (id: string) => `/prs/${encodeURIComponent(id)}`

export function usePrApi() {
  return {
    listPrs: (params: PrQueryParams, signal?: AbortSignal) =>
      request<PrListResponse>('/prs', { query: params, signal }),

    getPrDetail: (id: string, view: PrView, signal?: AbortSignal) =>
      request<PrDetailResponse>(prPath(id), { query: { view }, signal }),

    getTimeline: (id: string, cursor?: string, signal?: AbortSignal) =>
      request<TimelinePage>(`${prPath(id)}/timeline`, { query: { cursor }, signal }),

    getChecks: (id: string, signal?: AbortSignal) =>
      request<ChecksResponse>(`${prPath(id)}/checks`, { signal }),

    getAnalytics: (days = 90, signal?: AbortSignal) =>
      request<AnalyticsResponse>('/analytics', { query: { days }, signal }),

    getMe: (signal?: AbortSignal) => request<MeResponse>('/me', { signal }),

    getScopes: (signal?: AbortSignal) => request<ScopeItem[]>('/scopes', { signal }),

    updateScope: (repoId: string, body: UpdateScopeRequest) =>
      request<OkResponse>(`/scopes/${encodeURIComponent(repoId)}`, { method: 'PATCH', body }),

    markSeen: (id: string, version: number) =>
      request<OkResponse>(`${prPath(id)}/seen`, { method: 'POST', body: { version } }),

    setPin: (id: string, pinned: boolean) =>
      request<OkResponse>(`${prPath(id)}/pin`, { method: 'POST', body: { pinned } }),

    setSnooze: (id: string, until: string | null, currentVersion: number) =>
      request<OkResponse>(`${prPath(id)}/snooze`, {
        method: 'POST',
        body: { until, current_version: currentVersion },
      }),

    triggerSync: () => request<SyncStatusEvent>('/sync', { method: 'POST' }),
  }
}

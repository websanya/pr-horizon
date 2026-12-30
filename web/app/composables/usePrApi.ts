import type {
  IssueAction,
  IssueItem,
  IssuePage,
  IssueQuery,
} from '~/types/issues'
import type {
  AnalyticsResponse,
  AuthStatusResponse,
  ChecksResponse,
  MeResponse,
  OkResponse,
  PreferencesPayload,
  PrDetailResponse,
  PrListResponse,
  PrQueryParams,
  PrView,
  SavedView,
  ScopeItem,
  SelectScopesRequest,
  SyncStatusEvent,
  SyncSettings,
  TimelinePage,
  UpdateScopeRequest,
} from '~/types/api'

const API_BASE = '/api/v1'
const LOGIN_PATH = '/auth/login'

interface ApiOptions {
  method?: 'GET' | 'POST' | 'PATCH' | 'DELETE'
  query?: object
  body?: object
  signal?: AbortSignal
}

// Held in memory only. The session itself lives in an HttpOnly cookie that JS cannot read.
let csrfToken: string | null = null
let onUnauthorized: (() => void) | null = null
let writes = 0

export function hasPendingWrites(): boolean {
  return writes > 0
}

export function setCsrfToken(token: string | null): void {
  csrfToken = token
}

export function getCsrfToken(): string | null {
  return csrfToken
}

export function setUnauthorizedHandler(fn: (() => void) | null): void {
  onUnauthorized = fn
}

export function errorStatus(error: unknown): number | null {
  if (typeof error !== 'object' || error === null) return null
  const value = error as { statusCode?: unknown; status?: unknown }
  if (typeof value.statusCode === 'number') return value.statusCode
  return typeof value.status === 'number' ? value.status : null
}

async function request<T>(path: string, options: ApiOptions = {}): Promise<T> {
  const method = options.method ?? 'GET'
  const headers = method !== 'GET' && csrfToken ? { 'X-CSRF-Token': csrfToken } : undefined
  if (method !== 'GET') writes++
  try {
    const response = await $fetch(`${API_BASE}${path}`, {
      method,
      query: options.query as Record<string, unknown> | undefined,
      body: options.body as Record<string, unknown> | undefined,
      signal: options.signal,
      cache: 'no-store',
      credentials: 'same-origin',
      retry: 0,
      ...(headers ? { headers } : {}),
    })
    return response as T
  } catch (error) {
    if (errorStatus(error) === 401 && path !== LOGIN_PATH) onUnauthorized?.()
    throw error
  } finally {
    if (method !== 'GET') writes--
  }
}

// The caller stores the CSRF token, after checking that the response is not stale.
const authRequest = (path: string, options: ApiOptions = {}) => request<AuthStatusResponse>(path, options)

const prPath = (id: string) => `/prs/${encodeURIComponent(id)}`

export function usePrApi() {
  return {
    listIssues: (query: IssueQuery, signal?: AbortSignal) =>
      request<IssuePage>('/issues', { query, signal }),

    getIssue: (id: string, signal?: AbortSignal) =>
      request<IssueItem>(`/issues/${encodeURIComponent(id)}`, { signal }),

    actOnIssue: (id: string, body: IssueAction, signal?: AbortSignal) =>
      request<OkResponse>(`/issues/${encodeURIComponent(id)}`, {
        method: 'PATCH',
        body,
        signal,
      }),

    getAuthStatus: (signal?: AbortSignal) => authRequest('/auth/status', { signal }),

    login: (password: string) => authRequest(LOGIN_PATH, { method: 'POST', body: { password } }),

    logout: async () => {
      const response = await request<OkResponse>('/auth/logout', { method: 'POST' })
      csrfToken = null
      return response
    },

    connectPat: (token: string) => authRequest('/auth/pat', { method: 'POST', body: { token } }),

    startGithubOAuth: () => request<{ authorize_url: string }>('/auth/github/start', { method: 'POST' }),

    startGithubManifest: () => request<{ registration_url: string }>('/auth/github/manifest/start', { method: 'POST' }),

    forgetGithubManifest: () => request<void>('/auth/github/manifest/forget', { method: 'POST' }),

    disconnectGithub: () => authRequest('/auth/disconnect', { method: 'POST' }),

    getPreferences: (signal?: AbortSignal) => request<PreferencesPayload>('/preferences', { signal }),

    savePreferences: (savedViews: SavedView[]) =>
      request<OkResponse>('/preferences', { method: 'PATCH', body: { saved_views: savedViews } }),

    listPrs: (params: PrQueryParams, signal?: AbortSignal) =>
      request<PrListResponse>('/prs', { query: params, signal }),

    getPrDetail: (id: string, view: PrView, signal?: AbortSignal) =>
      request<PrDetailResponse>(prPath(id), { query: { view }, signal }),

    getTimeline: (id: string, cursor?: string, signal?: AbortSignal) =>
      request<TimelinePage>(`${prPath(id)}/timeline`, { query: { cursor }, signal }),

    getChecks: (id: string, signal?: AbortSignal, refresh?: boolean) =>
      request<ChecksResponse>(`${prPath(id)}/checks`, {
        query: refresh ? { refresh: true } : undefined,
        signal,
      }),

    getAnalytics: (days = 90, signal?: AbortSignal) =>
      request<AnalyticsResponse>('/analytics', { query: { days }, signal }),

    getMe: (signal?: AbortSignal) => request<MeResponse>('/me', { signal }),

    getScopes: (signal?: AbortSignal) => request<ScopeItem[]>('/scopes', { signal }),

    getSelectedScopeIds: (signal?: AbortSignal) => request<string[]>('/scopes/select', { signal }),

    selectScopes: (body: SelectScopesRequest, signal?: AbortSignal) => request<OkResponse>('/scopes/select', { method: 'POST', body, signal }),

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

    getSyncSettings: () => request<SyncSettings>('/sync/settings'),

    saveSyncSettings: (body: Pick<SyncSettings, 'mode' | 'interval_seconds'>) =>
      request<SyncSettings>('/sync/settings', { method: 'PATCH', body }),

    triggerSync: () => request<SyncStatusEvent>('/sync', { method: 'POST' }),
  }
}

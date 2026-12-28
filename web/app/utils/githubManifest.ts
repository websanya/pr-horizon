const REGISTER_PREFIX = '/api/v1/auth/github/manifest/register?state='
const BASE64URL = /^[A-Za-z0-9_-]+$/
const INSTALL = /^https:\/\/github\.com\/apps\/(?:[a-z0-9]|[a-z0-9][a-z0-9-]{0,98}[a-z0-9])\/installations\/new$/

export function isManifestRegisterUrl(value: unknown): value is string {
  return typeof value === 'string' && value.startsWith(REGISTER_PREFIX) && BASE64URL.test(value.slice(REGISTER_PREFIX.length))
}

export function safeInstallUrl(value: unknown): string | null {
  return typeof value === 'string' && INSTALL.test(value) ? value : null
}

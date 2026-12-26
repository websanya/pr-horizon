<script setup lang="ts">
import { computed, ref } from 'vue'
import type { AuthStatusResponse } from '../types/api'

const props = defineProps<{
  status: AuthStatusResponse
  busy: boolean
  error: string | null
  dark: boolean
}>()

const emit = defineEmits<{
  login: [password: string]
  'connect-pat': [token: string]
  'connect-app': []
  logout: []
  theme: []
}>()

const password = ref('')
const token = ref('')

const locked = computed(() => props.status.local_auth_required && !props.status.authenticated)
const onboarding = computed(() => !locked.value && !props.status.github_connected && !props.status.demo_mode)
const appReady = computed(() => props.status.github_app_configured && props.status.master_key_configured)
const tokenBlocked = computed(() => !props.status.master_key_configured || props.busy || !token.value.trim())

const permissions = [
  'Metadata', 'Pull requests', 'Issues', 'Checks', 'Commit statuses',
  'Actions (optional)', 'Deployments (optional)',
]
const limitations = [
  'Single resource owner',
  'Outside collaborator repos may be inaccessible',
  'Organization policy may block or require approval',
  'Some endpoints such as Checks may report unknown',
]

function submitPassword(): void {
  if (props.busy || !password.value) return
  const value = password.value
  password.value = ''
  emit('login', value)
}

function submitToken(): void {
  if (tokenBlocked.value) return
  const value = token.value.trim()
  token.value = ''
  emit('connect-pat', value)
}
</script>

<template>
  <main class="gate">
    <div class="top">
      <div class="brand">
        <svg width="28" height="28" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round">
          <path d="M2 13h7M15 13h7" />
          <circle cx="12" cy="13" r="2.5" />
          <path d="M5 5c4 0 5 2 6 5M19 21c-4 0-5-2-6-5" />
        </svg>
        <h1>PR Horizon</h1>
      </div>
      <div class="top-actions">
        <WlButton
          v-if="status.local_auth_required && status.authenticated"
          size="sm"
          :disabled="busy"
          @click="emit('logout')"
        >
          Sign out
        </WlButton>
        <WlButton size="sm" :aria-label="dark ? 'Switch to light theme' : 'Switch to dark theme'" @click="emit('theme')">
          {{ dark ? '☾ Dark' : '☀ Light' }}
        </WlButton>
      </div>
    </div>

    <div v-if="error" class="alert" role="alert">✕ {{ error }}</div>

    <section v-if="locked" class="card narrow" aria-labelledby="login-title">
      <h2 id="login-title">Local Password Login</h2>
      <form class="stack" @submit.prevent="submitPassword">
        <div @keydown.enter.prevent="submitPassword">
          <WlInput v-model="password" class="field" type="password" autocomplete="current-password" aria-label="Password" />
        </div>
        <WlButton :loading="busy" :disabled="busy" @click="submitPassword">Sign in</WlButton>
      </form>
    </section>

    <template v-else-if="onboarding">
      <p class="lead">Connect GitHub to load your pull requests.</p>
      <div class="cards">
        <section class="card" aria-labelledby="app-title">
          <h2 id="app-title">GitHub App OAuth <WlPill tone="neutral">Preferred</WlPill></h2>
          <p>Read-only permissions:</p>
          <ul>
            <li v-for="item in permissions" :key="item">{{ item }}</li>
          </ul>
          <WlButton v-if="appReady" class="cta" :loading="busy" :disabled="busy" @click="emit('connect-app')">
            Connect GitHub App
          </WlButton>
          <p v-else class="note">
            To enable this, configure <code>PR_HORIZON_GITHUB_APP_CLIENT_ID</code>,
            <code>PR_HORIZON_GITHUB_APP_CLIENT_SECRET</code>,
            <code>PR_HORIZON_GITHUB_APP_REDIRECT_URL</code> (its path is
            <code>/api/v1/auth/github/callback</code>) and <code>PR_HORIZON_MASTER_KEY</code> on the server.
          </p>
        </section>

        <section class="card" aria-labelledby="pat-title">
          <h2 id="pat-title">Fine-grained PAT (fast start)</h2>
          <p>Limitations:</p>
          <ul>
            <li v-for="item in limitations" :key="item">{{ item }}</li>
          </ul>
          <p v-if="!status.master_key_configured" class="note">
            <code>PR_HORIZON_MASTER_KEY</code> must be configured on the server before a token can be stored.
          </p>
          <form class="stack" @submit.prevent="submitToken">
            <div @keydown.enter.prevent="submitToken">
              <WlInput v-model="token" class="field" type="password" autocomplete="off" aria-label="Fine-grained GitHub token" />
            </div>
            <WlButton :loading="busy" :disabled="tokenBlocked" @click="submitToken">Connect token</WlButton>
          </form>
        </section>
      </div>
    </template>
  </main>
</template>

<style scoped>
.gate { box-sizing: border-box; display: flex; flex-direction: column; justify-content: center; gap: 16px; width: 100%; max-width: 880px; min-height: 100vh; margin: 0 auto; padding: 16px; }
.top { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 8px; }
.top-actions { display: flex; align-items: center; gap: 8px; }
.brand { display: flex; align-items: center; gap: 8px; }
h1 { margin: 0; font-size: 20px; }
h2 { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin: 0; font-size: 16px; }
p { margin: 0; }
ul { margin: 0; padding-left: 20px; }
.cards { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 320px), 1fr)); gap: 16px; }
.card { display: flex; flex-direction: column; gap: 12px; min-width: 0; padding: 16px; border: 1px solid color-mix(in srgb, currentColor 22%, transparent); border-radius: 10px; }
.narrow { width: 100%; max-width: 380px; box-sizing: border-box; align-self: center; }
.stack { display: grid; gap: 8px; margin-top: auto; }
.field, .field :deep(input) { display: block; width: 100%; box-sizing: border-box; }
.cta { margin-top: auto; }
.note, .lead { font-size: 13px; opacity: 0.8; }
code { overflow-wrap: anywhere; }
.alert { padding: 8px 12px; border: 1px solid color-mix(in srgb, currentColor 35%, transparent); border-radius: 8px; }
</style>

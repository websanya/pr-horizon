<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { AuthStatusResponse } from '../types/api'
import { safeInstallUrl } from '../utils/githubManifest'
import HorizonMark from './HorizonMark.vue'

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
  'manifest-start': []
  'forget-manifest': []
  logout: []
  theme: []
}>()

const password = ref('')
const token = ref('')
const confirmingForget = ref(false)
const manifestStep = ref(false)
const verificationOpened = ref(false)

const locked = computed(() => props.status.local_auth_required && !props.status.authenticated)
const onboarding = computed(() => !locked.value && !props.status.github_connected && !props.status.demo_mode)
const appReady = computed(() => props.status.github_app_configured && props.status.master_key_configured)
const manifestSaved = computed(() => props.status.local_auth_required && props.status.authenticated && !props.status.demo_mode && !props.status.github_connected && props.status.github_manifest_registered === true)
const manifestReady = computed(() => props.status.authenticated && props.status.github_manifest_available === true && !props.status.github_app_configured && !props.status.github_manifest_registered)
watch(manifestReady, (ready) => { if (!ready) { manifestStep.value = false; verificationOpened.value = false } })
const manifestProblem = computed(() => {
  switch (props.status.github_manifest_problem) {
    case 'missing_key': return 'The master key is missing. Restore the original PR_HORIZON_MASTER_KEY to use this registration.'
    case 'invalid_key': return 'The master key cannot decrypt this registration. Restore the original PR_HORIZON_MASTER_KEY.'
    case 'origin_mismatch': return 'The public origin differs from the one used for this registration. Restore the original PR_HORIZON_PUBLIC_ORIGIN.'
    case 'unsupported': return 'GitHub App registration is not supported by the current server configuration.'
    default: return 'A GitHub App registration is stored on this server.'
  }
})
watch(manifestSaved, (saved) => { if (!saved) confirmingForget.value = false })
const installUrl = computed(() => props.status.authenticated ? safeInstallUrl(props.status.github_app_install_url) : null)
const tokenBlocked = computed(() => !props.status.master_key_configured || props.busy || !token.value.trim())

const permissions = [
  'Metadata', 'Pull requests', 'Issues', 'Checks', 'Commit statuses',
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
        <HorizonMark :size="30" />
        <h1>Horizon</h1>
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

    <section v-else-if="onboarding && manifestStep" class="card" aria-labelledby="verify-title">
      <h2 id="verify-title">Set up GitHub App</h2>
      <p>1. Verify access on GitHub. Confirm access if prompted, then return here. Do not fill in the manual app form.</p>
      <a href="https://github.com/settings/apps/new" target="_blank" rel="noopener noreferrer" @click="verificationOpened = true" @auxclick.middle="verificationOpened = true">Verify access on GitHub</a>
      <p>2. Continue with the manifest to create your private app. If GitHub shows an empty form, return here, verify access and continue again.</p>
      <WlButton :disabled="busy || !verificationOpened" :loading="busy" @click="verificationOpened && emit('manifest-start')">Continue with manifest</WlButton>
      <WlButton :disabled="busy" @click="manifestStep = false; verificationOpened = false">Cancel</WlButton>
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
          <p v-if="!appReady && !status.github_manifest_registered">Create a private GitHub App and choose which repositories it can access.</p>
          <p v-else-if="installUrl">Install the app on your repositories, then connect your GitHub account.</p>
          <p v-if="!appReady" class="note">Setup requires <code>PR_HORIZON_MASTER_KEY</code>, <code>PR_HORIZON_PUBLIC_ORIGIN</code> and local password login configured on the server.</p>
          <p v-if="manifestSaved && status.github_manifest_problem" role="status">{{ manifestProblem }}</p>
          <WlButton v-if="manifestReady" class="cta" :loading="busy" :disabled="busy" @click="manifestStep = true">
            Set up GitHub App
          </WlButton>
          <a v-if="installUrl" :href="installUrl">Install or manage GitHub App</a>
          <WlButton v-if="appReady" class="cta" :loading="busy" :disabled="busy" @click="emit('connect-app')">
            Connect GitHub App
          </WlButton>
          <details v-if="manifestSaved" class="note">
            <summary>Manage local registration</summary>
            <p class="note">If the master key is lost, restore the original key first. This removes the local registration. It does not delete the GitHub App on GitHub.</p>
            <WlButton v-if="!confirmingForget" :disabled="busy" @click="confirmingForget = true">Forget local registration</WlButton>
            <template v-else>
              <p>Forget this local registration?</p>
              <WlButton :disabled="busy" :loading="busy" @click="confirmingForget = false; emit('forget-manifest')">Confirm forget</WlButton>
              <WlButton :disabled="busy" @click="confirmingForget = false">Cancel</WlButton>
            </template>
          </details>
          <details v-if="!appReady" class="note">
            <summary>Use an existing GitHub App</summary>
            Configure <code>PR_HORIZON_GITHUB_APP_CLIENT_ID</code>,
            <code>PR_HORIZON_GITHUB_APP_CLIENT_SECRET</code>,
            <code>PR_HORIZON_GITHUB_APP_REDIRECT_URL</code> (its path is
            <code>/api/v1/auth/github/callback</code>) and <code>PR_HORIZON_MASTER_KEY</code> on the server.
          </details>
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
.gate {
  box-sizing: border-box;
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 16px;
  width: 100%;
  max-width: 880px;
  min-height: 100vh;
  margin: 0 auto;
  padding: 16px;
}
.top { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 8px; }
.top-actions { display: flex; align-items: center; gap: 8px; }
.brand { display: flex; align-items: center; gap: 10px; }
h1 { margin: 0; font-size: 20px; font-weight: 700; letter-spacing: -0.01em; }
h2 { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin: 0; font-size: 16px; }
p { margin: 0; }
ul { margin: 0; padding-left: 20px; }
.cards { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 320px), 1fr)); gap: 16px; }
.card {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
  padding: 16px;
  background: var(--prh-surface, #ffffff);
  border: 1px solid var(--prh-border, color-mix(in srgb, currentColor 22%, transparent));
  border-radius: 12px;
  box-shadow: 0 1px 2px rgba(14, 29, 37, 0.06), 0 10px 26px rgba(14, 29, 37, 0.1);
}
.narrow { width: 100%; max-width: 380px; box-sizing: border-box; align-self: center; }
.stack { display: grid; gap: 8px; margin-top: auto; }
.field, .field :deep(input) { display: block; width: 100%; box-sizing: border-box; }
.cta { margin-top: auto; }
.note, .lead { font-size: 13px; opacity: 0.8; }
code { overflow-wrap: anywhere; }
.alert {
  padding: 8px 12px;
  background: var(--prh-surface, #ffffff);
  border: 1px solid var(--prh-border, color-mix(in srgb, currentColor 35%, transparent));
  border-left: 3px solid var(--prh-warn, #c2410c);
  border-radius: 8px;
}
</style>

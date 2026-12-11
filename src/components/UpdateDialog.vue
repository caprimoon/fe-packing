<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import {
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Download,
  ExternalLink,
  History,
  Loader2,
  RefreshCw,
  Settings2,
  ShieldCheck,
  Sparkles,
} from 'lucide-vue-next'
import Dialog from '@/components/ui/Dialog.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Checkbox from '@/components/ui/Checkbox.vue'
import Badge from '@/components/ui/Badge.vue'
import { api } from '@/lib/api'
import type {
  AppSettings,
  AppVersionInfo,
  GitHubReleaseEntry,
  UpdateCheckResult,
  UpdateProgressEvent,
} from '@/types/ipc'
import type { UnlistenFn } from '@tauri-apps/api/event'

const open = defineModel<boolean>('open', { required: true })

const props = defineProps<{
  versionInfo: AppVersionInfo | null
  settings: AppSettings | null
  initialResult: UpdateCheckResult | null
}>()

const emit = defineEmits<{
  (e: 'checked', result: UpdateCheckResult): void
  (e: 'settings-saved', settings: AppSettings): void
}>()

const checking = ref(false)
const installing = ref(false)
const savingSource = ref(false)
const showSourceConfig = ref(false)

const checkResult = ref<UpdateCheckResult | null>(null)
const checkError = ref<string | null>(null)
const progress = ref<UpdateProgressEvent | null>(null)
const sourceSavedMsg = ref<string | null>(null)

const githubRepo = ref('caprimoon/fe-packing')
const githubProxyUrl = ref('')
const autoCheckUpdates = ref(true)

let unlistenProgress: UnlistenFn | null = null

watch(open, async (val) => {
  if (val) {
    checkError.value = null
    sourceSavedMsg.value = null
    progress.value = null
    githubRepo.value =
      props.settings?.github_repo || props.versionInfo?.github_repo || 'caprimoon/fe-packing'
    githubProxyUrl.value =
      props.settings?.github_proxy_url ?? props.versionInfo?.github_proxy_url ?? ''
    autoCheckUpdates.value =
      props.settings?.auto_check_updates ?? props.versionInfo?.auto_check_updates ?? true

    if (props.initialResult && !checkResult.value) {
      checkResult.value = props.initialResult
    }
    if (!checkResult.value) {
      await handleCheckUpdates()
    }
  }
})

watch(
  () => props.initialResult,
  (val) => {
    if (val) checkResult.value = val
  },
)

onUnmounted(() => {
  if (unlistenProgress) {
    unlistenProgress()
    unlistenProgress = null
  }
})

const currentVersion = computed(
  () => checkResult.value?.current_version ?? props.versionInfo?.version ?? '1.0.0',
)
const installModeLabel = computed(() => {
  const mode = checkResult.value?.install_mode ?? props.versionInfo?.install_mode ?? 'portable'
  return mode === 'nsis' ? '标准安装版' : '绿色便携版'
})
const latestRelease = computed(() => checkResult.value?.latest_release ?? null)
const releases = computed(() => checkResult.value?.releases ?? [])

function formatBytes(bytes?: number | null): string {
  if (!bytes || bytes <= 0) return '0 B'
  const mb = bytes / (1024 * 1024)
  if (mb >= 1) return `${mb.toFixed(1)} MB`
  return `${Math.round(bytes / 1024)} KB`
}

function formatDate(iso?: string): string {
  if (!iso) return ''
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return iso
  return d.toLocaleString('zh-CN', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  })
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

function formatInlineMarkdown(raw: string): string {
  let s = escapeHtml(raw)
  s = s.replace(
    /`([^`]+)`/g,
    '<code class="rounded bg-muted px-1 py-0.5 font-mono text-[11px] text-foreground">$1</code>',
  )
  s = s.replace(/\*\*([^*]+)\*\*/g, '<strong class="font-semibold text-foreground">$1</strong>')
  return s
}

function renderReleaseMarkdown(body: string): string {
  const trimmed = body.trim()
  if (!trimmed) {
    return '<p class="text-muted-foreground">该版本未填写更新说明。</p>'
  }
  const lines = trimmed.split(/\r?\n/)
  const out: string[] = []
  let inList = false

  for (const rawLine of lines) {
    const line = rawLine.trim()
    if (!line) {
      if (inList) {
        out.push('</ul>')
        inList = false
      }
      continue
    }

    const headingMatch = line.match(/^(#{1,4})\s+(.+)$/)
    if (headingMatch) {
      if (inList) {
        out.push('</ul>')
        inList = false
      }
      out.push(
        `<div class="mt-2 mb-1 text-[11px] font-semibold text-foreground">${formatInlineMarkdown(
          headingMatch[2],
        )}</div>`,
      )
      continue
    }

    const listMatch = line.match(/^[-*+]\s+(.+)$/)
    if (listMatch) {
      if (!inList) {
        out.push('<ul class="list-disc pl-4 space-y-0.5 text-[11px] text-muted-foreground">')
        inList = true
      }
      out.push(`<li>${formatInlineMarkdown(listMatch[1])}</li>`)
      continue
    }

    if (inList) {
      out.push('</ul>')
      inList = false
    }
    out.push(
      `<p class="text-[11px] text-muted-foreground leading-relaxed">${formatInlineMarkdown(line)}</p>`,
    )
  }

  if (inList) out.push('</ul>')
  return out.join('')
}

async function handleCheckUpdates() {
  checking.value = true
  checkError.value = null
  try {
    const res = await api.checkForUpdates(githubRepo.value.trim() || null)
    checkResult.value = res
    emit('checked', res)
  } catch (err) {
    checkError.value = String(err)
  } finally {
    checking.value = false
  }
}

async function handleSaveSourceSettings() {
  sourceSavedMsg.value = null
  checkError.value = null
  savingSource.value = true
  try {
    const saved = await api.saveUpdateSettings({
      githubRepo: githubRepo.value.trim() || 'caprimoon/fe-packing',
      githubProxyUrl: githubProxyUrl.value.trim(),
      autoCheckUpdates: autoCheckUpdates.value,
    })
    emit('settings-saved', saved)
    sourceSavedMsg.value = '更新源设置已保存'
  } catch (err) {
    checkError.value = String(err)
  } finally {
    savingSource.value = false
  }
}

async function handleInstallRelease(rel: GitHubReleaseEntry) {
  const asset = rel.recommended_asset
  if (!asset) {
    checkError.value = '该版本未包含 Windows 可执行安装包或便携包附件，请前往 GitHub 页面手动下载'
    return
  }

  installing.value = true
  checkError.value = null
  progress.value = {
    stage: 'downloading',
    downloaded_bytes: 0,
    total_bytes: asset.size || null,
    percent: 0,
    message: `准备下载 ${asset.name}...`,
  }

  try {
    if (!unlistenProgress) {
      unlistenProgress = await api.onUpdateProgress((evt) => {
        progress.value = evt
      })
    }
    await api.downloadAndInstallUpdate({
      assetName: asset.name,
      downloadUrl: asset.download_url,
      checksumUrl: rel.checksum_asset?.download_url ?? null,
      githubProxyUrl: githubProxyUrl.value.trim() || null,
    })
  } catch (err) {
    checkError.value = String(err)
    installing.value = false
  }
}
</script>

<template>
  <Dialog
    v-model:open="open"
    title="版本与在线更新"
    description="查看当前版本、GitHub Releases 在线更新与完整版本更新日志"
    max-width-class="max-w-2xl"
  >
    <div class="space-y-4 text-xs">
      <!-- Current Version Summary Card -->
      <div class="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-muted/30 p-3.5">
        <div class="space-y-1">
          <div class="flex items-center gap-2">
            <span class="text-sm font-semibold text-foreground">FE Packing</span>
            <Badge variant="default" class="font-mono">v{{ currentVersion }}</Badge>
            <Badge variant="outline" class="text-[10px]">{{ installModeLabel }}</Badge>
          </div>
          <div class="text-[11px] text-muted-foreground">
            开源更新源：
            <button
              type="button"
              class="font-mono text-primary hover:underline cursor-pointer"
              @click="api.openExternalUrl(`https://github.com/${githubRepo}`)"
            >
              https://github.com/{{ githubRepo }}
            </button>
          </div>
        </div>

        <div class="flex items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            :disabled="checking || installing"
            @click="showSourceConfig = !showSourceConfig"
          >
            <Settings2 class="h-3.5 w-3.5" />
            <span>更新源配置</span>
            <ChevronUp v-if="showSourceConfig" class="h-3.5 w-3.5" />
            <ChevronDown v-else class="h-3.5 w-3.5" />
          </Button>

          <Button
            variant="default"
            size="sm"
            :disabled="checking || installing"
            @click="handleCheckUpdates"
          >
            <Loader2 v-if="checking" class="h-3.5 w-3.5 animate-spin" />
            <RefreshCw v-else class="h-3.5 w-3.5" />
            <span>{{ checking ? '检查中...' : '检查更新' }}</span>
          </Button>
        </div>
      </div>

      <!-- Collapsible Source & Proxy Settings -->
      <div
        v-if="showSourceConfig"
        class="rounded-lg border border-border bg-card p-3.5 space-y-3"
      >
        <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div>
            <label class="mb-1 block font-medium text-foreground">GitHub 仓库（owner/repo）</label>
            <Input v-model="githubRepo" placeholder="caprimoon/fe-packing" class="font-mono" />
          </div>
          <div>
            <label class="mb-1 block font-medium text-foreground">
              下载加速代理前缀（可选）
            </label>
            <Input
              v-model="githubProxyUrl"
              placeholder="直连留空，例如 https://gh-proxy.com/"
              class="font-mono"
            />
          </div>
        </div>

        <div class="flex flex-wrap items-center justify-between gap-2">
          <label class="flex items-center gap-2 cursor-pointer select-none">
            <Checkbox v-model="autoCheckUpdates" />
            <span>启动时及运行期间自动检查新版本（有更新时顶部提醒）</span>
          </label>

          <div class="flex items-center gap-2">
            <span v-if="sourceSavedMsg" class="text-[11px] text-emerald-700">
              {{ sourceSavedMsg }}
            </span>
            <Button
              variant="outline"
              size="sm"
              :disabled="savingSource"
              @click="handleSaveSourceSettings"
            >
              {{ savingSource ? '保存中...' : '保存配置' }}
            </Button>
          </div>
        </div>
      </div>

      <!-- Error Banner -->
      <div
        v-if="checkError"
        class="flex items-start justify-between gap-2 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-700"
      >
        <div class="flex items-start gap-2">
          <AlertCircle class="mt-0.5 h-4 w-4 shrink-0" />
          <span class="break-all">{{ checkError }}</span>
        </div>
        <button
          v-if="!showSourceConfig"
          type="button"
          class="shrink-0 text-[11px] font-medium underline cursor-pointer"
          @click="showSourceConfig = true"
        >
          配置代理
        </button>
      </div>

      <!-- Available Update Banner -->
      <div
        v-if="checkResult?.has_update && latestRelease"
        class="rounded-lg border border-emerald-300 bg-emerald-50/80 p-3.5 space-y-3"
      >
        <div class="flex flex-wrap items-start justify-between gap-3">
          <div class="space-y-1">
            <div class="flex items-center gap-2">
              <Sparkles class="h-4 w-4 text-emerald-600" />
              <span class="font-semibold text-emerald-900">
                发现新版本 {{ latestRelease.tag_name }}
              </span>
              <span class="text-[11px] text-emerald-800">{{ latestRelease.name }}</span>
            </div>
            <div class="flex flex-wrap items-center gap-2 text-[11px] text-emerald-800">
              <span v-if="latestRelease.recommended_asset">
                适配更新包：<code class="font-mono">{{ latestRelease.recommended_asset.name }}</code>
                ({{ formatBytes(latestRelease.recommended_asset.size) }})
              </span>
              <span
                v-if="latestRelease.checksum_asset"
                class="inline-flex items-center gap-1 text-emerald-700"
              >
                <ShieldCheck class="h-3.5 w-3.5" />
                支持 SHA256 完整性校验
              </span>
            </div>
          </div>

          <Button
            variant="default"
            size="default"
            class="bg-emerald-600 hover:bg-emerald-700 text-white"
            :disabled="installing || !latestRelease.recommended_asset"
            @click="handleInstallRelease(latestRelease)"
          >
            <Loader2 v-if="installing" class="h-3.5 w-3.5 animate-spin" />
            <Download v-else class="h-3.5 w-3.5" />
            <span>{{ installing ? '正在更新...' : '立即更新并重启' }}</span>
          </Button>
        </div>

        <!-- Download / Verify Progress Bar -->
        <div v-if="progress" class="space-y-1.5 rounded-md border border-emerald-200 bg-card p-2.5">
          <div class="flex items-center justify-between text-[11px]">
            <span class="font-medium text-foreground">{{ progress.message }}</span>
            <span class="font-mono text-muted-foreground">
              {{ formatBytes(progress.downloaded_bytes) }}
              <template v-if="progress.total_bytes">
                / {{ formatBytes(progress.total_bytes) }} ({{ progress.percent.toFixed(0) }}%)
              </template>
            </span>
          </div>
          <div class="h-2 w-full overflow-hidden rounded-full bg-muted">
            <div
              class="h-full rounded-full bg-emerald-600 transition-all duration-150"
              :style="{ width: `${Math.max(4, progress.percent)}%` }"
            />
          </div>
        </div>
      </div>

      <!-- Already Up-To-Date Banner -->
      <div
        v-else-if="checkResult && !checkResult.has_update && !checkError"
        class="flex items-center justify-between rounded-md border border-emerald-200 bg-emerald-50 px-3 py-2 text-xs text-emerald-800"
      >
        <div class="flex items-center gap-2">
          <CheckCircle2 class="h-4 w-4 text-emerald-600 shrink-0" />
          <span>当前版本 v{{ currentVersion }} 已是 GitHub 最新版本</span>
        </div>
        <span class="text-[11px] text-emerald-700">
          检查于 {{ formatDate(checkResult.checked_at) }}
        </span>
      </div>

      <!-- Release Notes / Changelog Timeline -->
      <div class="space-y-2">
        <div class="flex items-center justify-between">
          <div class="flex items-center gap-1.5 font-semibold text-foreground">
            <History class="h-3.5 w-3.5 text-primary" />
            <span>版本更新日志 ({{ releases.length }})</span>
          </div>
        </div>

        <div
          v-if="releases.length === 0 && !checking"
          class="rounded-lg border border-dashed border-border p-6 text-center text-muted-foreground"
        >
          暂无可显示的 GitHub Release 日志
        </div>

        <div class="max-h-72 space-y-2.5 overflow-y-auto pr-1">
          <div
            v-for="(rel, idx) in releases"
            :key="rel.tag_name"
            class="rounded-lg border border-border bg-card p-3 space-y-2"
            :class="rel.is_current ? 'border-primary/50 bg-accent/20' : ''"
          >
            <div class="flex flex-wrap items-center justify-between gap-2">
              <div class="flex flex-wrap items-center gap-1.5">
                <Badge variant="default" class="font-mono">{{ rel.tag_name }}</Badge>
                <span class="font-semibold text-foreground">{{ rel.name }}</span>
                <Badge v-if="idx === 0 && !rel.prerelease" variant="success" class="text-[10px]">
                  最新
                </Badge>
                <Badge v-if="rel.is_current" variant="outline" class="text-[10px] border-primary text-primary">
                  当前版本
                </Badge>
                <Badge v-if="rel.prerelease" variant="warning" class="text-[10px]">
                  预发布
                </Badge>
              </div>

              <div class="flex items-center gap-2 text-[11px] text-muted-foreground">
                <span>{{ formatDate(rel.published_at) }}</span>
                <button
                  type="button"
                  class="inline-flex items-center gap-1 text-primary hover:underline cursor-pointer"
                  @click="api.openExternalUrl(rel.html_url)"
                >
                  <span>GitHub</span>
                  <ExternalLink class="h-3 w-3" />
                </button>
              </div>
            </div>

            <!-- eslint-disable-next-line vue/no-v-html -->
            <div v-html="renderReleaseMarkdown(rel.body)" />
          </div>
        </div>
      </div>
    </div>

    <template #footer>
      <Button variant="outline" :disabled="installing" @click="open = false">关闭</Button>
    </template>
  </Dialog>
</template>

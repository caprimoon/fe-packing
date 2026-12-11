<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { AlertCircle, Loader2, ScanSearch, Search, ShieldCheck } from 'lucide-vue-next'
import Dialog from '@/components/ui/Dialog.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Checkbox from '@/components/ui/Checkbox.vue'
import { api } from '@/lib/api'
import type {
  BranchInfo,
  EnvironmentRecord,
  NginxRootCandidate,
  ServerProfile,
} from '@/types/ipc'

const open = defineModel<boolean>('open', { required: true })

const props = defineProps<{
  environment: EnvironmentRecord | null
  servers: ServerProfile[]
  branches: BranchInfo[]
  projectDefaultBranch: string
}>()

const emit = defineEmits<{
  (e: 'saved', env: EnvironmentRecord): void
  (e: 'open-servers'): void
  (e: 'servers-changed'): void
}>()

const displayName = ref('')
const isProd = ref(false)
const outDir = ref('dist')
const defaultBranch = ref('')
const serverId = ref<string>('')
const remoteDir = ref('')
const healthCheckUrl = ref('')
const saving = ref(false)
const errorMsg = ref<string | null>(null)

const scanningNginx = ref(false)
const nginxScanError = ref<string | null>(null)
const nginxCandidates = ref<NginxRootCandidate[]>([])
const nginxFilter = ref('')
const filteredNginxCandidates = computed(() => {
  const q = nginxFilter.value.trim().toLowerCase()
  if (!q) return nginxCandidates.value
  return nginxCandidates.value.filter(
    (c) =>
      c.path.toLowerCase().includes(q) ||
      c.port.toLowerCase().includes(q) ||
      (c.server_name ?? '').toLowerCase().includes(q) ||
      (c.location ?? '').toLowerCase().includes(q),
  )
})
const untrustedPrompt = ref<{
  serverId: string
  keyType: string
  fingerprint: string
} | null>(null)
const trustingFingerprint = ref(false)

watch(open, (val) => {
  if (!val || !props.environment) return
  errorMsg.value = null
  nginxScanError.value = null
  nginxCandidates.value = []
  nginxFilter.value = ''
  untrustedPrompt.value = null
  displayName.value = props.environment.display_name
  isProd.value = props.environment.is_prod
  outDir.value = props.environment.out_dir
  defaultBranch.value = props.environment.default_branch ?? ''
  serverId.value = props.environment.server_id ?? ''
  remoteDir.value = props.environment.remote_dir ?? ''
  healthCheckUrl.value = props.environment.health_check_url ?? ''
})

watch(serverId, () => {
  nginxCandidates.value = []
  nginxFilter.value = ''
  nginxScanError.value = null
  untrustedPrompt.value = null
})

async function handleScanNginx() {
  if (!serverId.value) return
  scanningNginx.value = true
  nginxScanError.value = null
  untrustedPrompt.value = null
  try {
    const items = await api.scanServerNginxDirectories(serverId.value)
    nginxCandidates.value = items
    if (items.length === 0) {
      nginxScanError.value = '未在常规 Nginx 配置中扫描到明确的静态目录，请手动输入路径'
    }
  } catch (err) {
    const msg = String(err)
    const marker = 'HOST_FINGERPRINT_UNVERIFIED|'
    const idx = msg.indexOf(marker)
    if (idx !== -1) {
      const parts = msg.slice(idx + marker.length).split('|')
      if (parts.length >= 2) {
        untrustedPrompt.value = {
          serverId: serverId.value,
          keyType: parts[0].trim(),
          fingerprint: parts[1].trim(),
        }
        return
      }
    }
    nginxScanError.value = msg
  } finally {
    scanningNginx.value = false
  }
}

async function trustAndRescanNginx() {
  if (!untrustedPrompt.value) return
  trustingFingerprint.value = true
  try {
    await api.trustServerFingerprint(
      untrustedPrompt.value.serverId,
      untrustedPrompt.value.fingerprint,
    )
    untrustedPrompt.value = null
    emit('servers-changed')
    await handleScanNginx()
  } catch (err) {
    nginxScanError.value = String(err)
  } finally {
    trustingFingerprint.value = false
  }
}

function applyNginxCandidate(path: string) {
  if (path) {
    remoteDir.value = path
  }
}

async function handleSave() {
  if (!props.environment) return
  saving.value = true
  errorMsg.value = null
  try {
    const updated = await api.saveEnvironmentConfig({
      environmentId: props.environment.id,
      displayName: displayName.value,
      isProd: isProd.value,
      outDir: outDir.value,
      defaultBranch: defaultBranch.value.trim() ? defaultBranch.value.trim() : null,
      serverId: serverId.value ? serverId.value : null,
      remoteDir: remoteDir.value.trim() ? remoteDir.value.trim() : null,
      healthCheckUrl: healthCheckUrl.value.trim() ? healthCheckUrl.value.trim() : null,
    })
    emit('saved', updated)
    open.value = false
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <Dialog
    v-model:open="open"
    :title="`环境配置 · ${environment?.script_name ?? ''}`"
    description="绑定目标 SSH 服务器、远端部署路径及可选 HTTP 健康检查地址"
    max-width-class="max-w-xl"
  >
    <div v-if="environment" class="space-y-3.5 text-xs">
      <div
        v-if="errorMsg"
        class="flex items-start gap-2 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-red-700"
      >
        <AlertCircle class="mt-0.5 h-4 w-4 shrink-0" />
        <span>{{ errorMsg }}</span>
      </div>

      <div class="grid grid-cols-2 gap-3">
        <div class="space-y-1">
          <label class="font-medium text-foreground">环境备注名（留空用默认后缀）</label>
          <Input v-model="displayName" placeholder="例如 207 开发" />
        </div>
        <div class="space-y-1">
          <label class="font-medium text-foreground">本地构建输出目录</label>
          <Input v-model="outDir" placeholder="dist" class="font-mono" />
        </div>
      </div>

      <div class="space-y-1">
        <label class="font-medium text-foreground">环境默认构建分支（切换该环境时自动选中）</label>
        <select
          v-model="defaultBranch"
          class="h-8 w-full rounded-md border border-input bg-card px-2.5 text-xs font-mono text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
        >
          <option value="">继承项目默认 ({{ projectDefaultBranch }})</option>
          <option v-for="b in branches" :key="b.full_ref" :value="b.name">
            {{ b.name }} ({{ b.short_sha }})
          </option>
        </select>
      </div>

      <div class="flex items-center gap-2 pt-1">
        <Checkbox v-model="isProd" />
        <span class="text-foreground">标记为正式环境（部署时要求输入环境名称二次确认）</span>
      </div>

      <div class="space-y-1">
        <div class="flex items-center justify-between">
          <label class="font-medium text-foreground">目标 SSH 服务器</label>
          <button
            type="button"
            class="text-[11px] text-primary hover:underline cursor-pointer"
            @click="emit('open-servers')"
          >
            去管理服务器
          </button>
        </div>
        <select
          v-model="serverId"
          class="h-8 w-full rounded-md border border-input bg-card px-2.5 text-xs text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
        >
          <option value="">暂不绑定</option>
          <option v-for="s in servers" :key="s.id" :value="s.id">
            {{ s.name }} ({{ s.username }}@{{ s.host }}:{{ s.port }})
          </option>
        </select>
      </div>

      <div class="space-y-1.5">
        <div class="flex items-center justify-between">
          <label class="font-medium text-foreground">远端正式部署目录（POSIX 绝对路径）</label>
          <Button
            variant="outline"
            size="sm"
            class="h-6 px-2 text-[11px]"
            :disabled="!serverId || scanningNginx"
            @click="handleScanNginx"
          >
            <Loader2 v-if="scanningNginx" class="h-3 w-3 animate-spin" />
            <ScanSearch v-else class="h-3 w-3" />
            <span>{{ scanningNginx ? '扫描 Nginx 中...' : '扫描 Nginx 目录' }}</span>
          </Button>
        </div>

        <!-- Inline Host Key Trust Prompt when first connecting to scan Nginx -->
        <div
          v-if="untrustedPrompt"
          class="rounded-md border border-amber-300 bg-amber-50 p-2.5 text-[11px] text-amber-900 space-y-2"
        >
          <div class="font-medium">
            首次连接该服务器，需先确认并保存 SSH 主机指纹：
          </div>
          <div class="font-mono text-[10px] break-all text-amber-800">
            {{ untrustedPrompt.keyType }} · {{ untrustedPrompt.fingerprint }}
          </div>
          <Button
            variant="default"
            size="sm"
            :disabled="trustingFingerprint"
            @click="trustAndRescanNginx"
          >
            <Loader2 v-if="trustingFingerprint" class="h-3 w-3 animate-spin" />
            <ShieldCheck v-else class="h-3 w-3" />
            <span>{{ trustingFingerprint ? '信任并扫描中...' : '信任指纹并重新扫描' }}</span>
          </Button>
        </div>

        <div
          v-if="nginxCandidates.length > 0"
          class="rounded-md border border-primary/30 bg-accent/25 p-2 space-y-1.5"
        >
          <div class="flex items-center justify-between gap-2">
            <span class="text-[11px] font-medium text-foreground">
              扫描到 {{ nginxCandidates.length }} 个 Nginx 目录（点击填入）
            </span>
            <div class="relative flex items-center w-48">
              <Search class="pointer-events-none absolute left-2 h-3 w-3 text-muted-foreground" />
              <input
                v-model="nginxFilter"
                type="text"
                placeholder="过滤端口 / 域名 / 路径..."
                class="h-6 w-full rounded border border-input bg-card pl-6 pr-2 text-[11px] text-foreground focus:outline-none focus:ring-1 focus:ring-ring"
              />
            </div>
          </div>
          <div class="max-h-36 overflow-y-auto divide-y divide-border rounded border border-border bg-card">
            <button
              v-for="(item, i) in filteredNginxCandidates"
              :key="i"
              type="button"
              class="flex w-full items-center justify-between gap-2 px-2.5 py-1.5 text-left text-[11px] hover:bg-accent/50 cursor-pointer"
              :class="remoteDir === item.path ? 'bg-accent/70 font-medium' : ''"
              @click="applyNginxCandidate(item.path)"
            >
              <span class="truncate font-mono text-foreground" :title="item.path">
                {{ item.path }}
              </span>
              <span class="shrink-0 font-mono text-[10px] text-muted-foreground">
                :{{ item.port }}{{ item.server_name ? ` · ${item.server_name}` : '' }}
              </span>
            </button>
            <div
              v-if="filteredNginxCandidates.length === 0"
              class="py-3 text-center text-[11px] text-muted-foreground"
            >
              无匹配项
            </div>
          </div>
        </div>

        <div v-if="nginxScanError" class="text-[11px] text-amber-700">
          {{ nginxScanError }}
        </div>

        <Input
          v-model="remoteDir"
          placeholder="/var/www/my-web-app"
          class="font-mono"
        />
        <p class="text-[11px] text-muted-foreground">
          部署时将在同父目录下自动创建 <code class="font-mono">-temp</code> 临时上传目录与
          <code class="font-mono">-bak</code> 回滚目录。
        </p>
      </div>

      <div class="space-y-1">
        <label class="font-medium text-foreground">健康检查 URL（可选）</label>
        <Input
          v-model="healthCheckUrl"
          placeholder="http://192.168.1.100/health 或留空仅做文件完整性校验"
          class="font-mono"
        />
      </div>
    </div>

    <template #footer>
      <Button variant="outline" @click="open = false">取消</Button>
      <Button variant="default" :disabled="saving" @click="handleSave">
        {{ saving ? '保存中...' : '保存配置' }}
      </Button>
    </template>
  </Dialog>
</template>

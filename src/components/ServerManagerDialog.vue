<script setup lang="ts">
import { ref, watch } from 'vue'
import { open as openFileDialog } from '@tauri-apps/plugin-dialog'
import {
  AlertCircle,
  CheckCircle2,
  KeyRound,
  Plus,
  Server,
  ShieldCheck,
  Trash2,
  Wifi,
} from 'lucide-vue-next'
import Dialog from '@/components/ui/Dialog.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Badge from '@/components/ui/Badge.vue'
import { api } from '@/lib/api'
import type { ConnectionTestResult, ServerProfile } from '@/types/ipc'

const open = defineModel<boolean>('open', { required: true })

const props = defineProps<{
  servers: ServerProfile[]
}>()

const emit = defineEmits<{
  (e: 'changed'): void
}>()

const selectedId = ref<string | null>(null)
const name = ref('')
const host = ref('')
const port = ref(22)
const username = ref('root')
const authType = ref<'password' | 'private_key' | 'agent'>('password')
const secret = ref('')
const privateKeyPath = ref('')
const remark = ref('')
const hostFingerprint = ref<string | null>(null)

const saving = ref(false)
const testing = ref(false)
const errorMsg = ref<string | null>(null)
const testResult = ref<ConnectionTestResult | null>(null)

const deleteTarget = ref<ServerProfile | null>(null)
const deleteDialogOpen = ref(false)
const deleting = ref(false)

watch(open, (val) => {
  if (!val) return
  errorMsg.value = null
  testResult.value = null
  if (props.servers.length > 0 && !selectedId.value) {
    loadServer(props.servers[0])
  } else if (props.servers.length === 0) {
    startNew()
  }
})

function startNew() {
  selectedId.value = null
  name.value = ''
  host.value = ''
  port.value = 22
  username.value = 'root'
  authType.value = 'password'
  secret.value = ''
  privateKeyPath.value = ''
  remark.value = ''
  hostFingerprint.value = null
  errorMsg.value = null
  testResult.value = null
}

function loadServer(s: ServerProfile) {
  selectedId.value = s.id
  name.value = s.name
  host.value = s.host
  port.value = s.port
  username.value = s.username
  authType.value = (s.auth_type as 'password' | 'private_key' | 'agent') || 'password'
  secret.value = ''
  privateKeyPath.value = s.private_key_path ?? ''
  remark.value = s.remark ?? ''
  hostFingerprint.value = s.host_fingerprint
  errorMsg.value = null
  testResult.value = null
}

async function pickKeyFile() {
  const picked = await openFileDialog({
    multiple: false,
    title: '选择 SSH 私钥文件',
  })
  if (typeof picked === 'string') {
    privateKeyPath.value = picked
  }
}

async function handleSave(): Promise<ServerProfile | null> {
  saving.value = true
  errorMsg.value = null
  try {
    const saved = await api.saveServer({
      id: selectedId.value,
      name: name.value,
      host: host.value,
      port: Number(port.value) || 22,
      username: username.value,
      auth_type: authType.value,
      secret: secret.value ? secret.value : null,
      keep_existing_secret: !secret.value,
      private_key_path: privateKeyPath.value || null,
      host_fingerprint: hostFingerprint.value,
      remark: remark.value || null,
    })
    selectedId.value = saved.id
    secret.value = ''
    emit('changed')
    return saved
  } catch (err) {
    errorMsg.value = String(err)
    return null
  } finally {
    saving.value = false
  }
}

async function handleSaveAndTest() {
  testResult.value = null
  const saved = await handleSave()
  if (!saved) return
  testing.value = true
  try {
    testResult.value = await api.testServerConnection(saved.id)
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    testing.value = false
  }
}

async function trustFingerprint() {
  if (!selectedId.value || !testResult.value?.host_fingerprint) return
  await api.trustServerFingerprint(selectedId.value, testResult.value.host_fingerprint)
  hostFingerprint.value = testResult.value.host_fingerprint
  testResult.value = {
    ...testResult.value,
    requires_fingerprint_trust: false,
  }
  emit('changed')
}

function askDeleteServer(srv: ServerProfile) {
  deleteTarget.value = srv
  deleteDialogOpen.value = true
}

async function confirmDeleteServer() {
  if (!deleteTarget.value) return
  deleting.value = true
  try {
    const removedId = deleteTarget.value.id
    await api.deleteServer(removedId)
    deleteDialogOpen.value = false
    deleteTarget.value = null
    if (selectedId.value === removedId) {
      startNew()
    }
    emit('changed')
  } finally {
    deleting.value = false
  }
}
</script>

<template>
  <Dialog
    v-model:open="open"
    title="SSH 服务器管理"
    description="账号密码经 Windows DPAPI 加密后保存在本地 SQLite，仅用于受控部署与回滚"
    max-width-class="max-w-3xl"
  >
    <div class="grid h-[430px] grid-cols-12 gap-4 overflow-hidden">
      <!-- Left Server List (independently scrollable) -->
      <div class="col-span-4 flex min-h-0 flex-col border-r border-border pr-3">
        <Button variant="outline" size="sm" class="mb-2.5 w-full shrink-0" @click="startNew">
          <Plus class="h-3.5 w-3.5" />
          <span>新增服务器</span>
        </Button>

        <div class="flex-1 space-y-1.5 overflow-y-auto pr-0.5">
          <div
            v-if="servers.length === 0"
            class="py-8 text-center text-xs text-muted-foreground"
          >
            暂无服务器
          </div>
          <div
            v-for="s in servers"
            :key="s.id"
            role="button"
            tabindex="0"
            class="group flex items-center justify-between gap-2 rounded-md border p-2 text-xs transition-colors cursor-pointer"
            :class="
              selectedId === s.id
                ? 'border-primary bg-accent/60'
                : 'border-border bg-card hover:bg-muted/50'
            "
            @click="loadServer(s)"
          >
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-1.5">
                <span class="font-medium text-foreground truncate">{{ s.name }}</span>
                <Badge v-if="s.host_fingerprint" variant="success" class="shrink-0 px-1 py-0 text-[9px]">
                  已验
                </Badge>
              </div>
              <div class="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">
                {{ s.username }}@{{ s.host }}:{{ s.port }}
              </div>
            </div>

            <button
              type="button"
              class="shrink-0 rounded p-1 text-muted-foreground/70 opacity-60 transition-opacity hover:bg-red-50 hover:text-destructive group-hover:opacity-100 cursor-pointer"
              :title="`删除服务器 ${s.name}`"
              @click.stop="askDeleteServer(s)"
            >
              <Trash2 class="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      </div>

      <!-- Right Form (independently scrollable, always visible) -->
      <div class="col-span-8 min-h-0 space-y-3 overflow-y-auto pr-1 text-xs">
        <div
          v-if="errorMsg"
          class="flex items-start gap-2 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-red-700"
        >
          <AlertCircle class="mt-0.5 h-4 w-4 shrink-0" />
          <span>{{ errorMsg }}</span>
        </div>

        <div class="grid grid-cols-2 gap-3">
          <div class="space-y-1">
            <label class="font-medium text-foreground">连接名称</label>
            <Input v-model="name" placeholder="例如 207-内部测试" />
          </div>
          <div class="space-y-1">
            <label class="font-medium text-foreground">备注（可选）</label>
            <Input v-model="remark" placeholder="测试环境前端服务器" />
          </div>
        </div>

        <div class="grid grid-cols-12 gap-3">
          <div class="col-span-6 space-y-1">
            <label class="font-medium text-foreground">主机 IP / 域名</label>
            <Input v-model="host" placeholder="192.168.1.100" class="font-mono" />
          </div>
          <div class="col-span-2 space-y-1">
            <label class="font-medium text-foreground">端口</label>
            <Input v-model="port" type="number" class="font-mono" />
          </div>
          <div class="col-span-4 space-y-1">
            <label class="font-medium text-foreground">SSH 用户名</label>
            <Input v-model="username" placeholder="root" class="font-mono" />
          </div>
        </div>

        <div class="space-y-1">
          <label class="font-medium text-foreground">认证方式</label>
          <select
            v-model="authType"
            class="h-8 w-full rounded-md border border-input bg-card px-2.5 text-xs text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
          >
            <option value="password">账号 + 密码（保存在本地加密 SQLite）</option>
            <option value="private_key">SSH 私钥文件</option>
            <option value="agent">系统 SSH Agent</option>
          </select>
        </div>

        <div v-if="authType === 'private_key'" class="space-y-1">
          <label class="font-medium text-foreground">私钥文件路径</label>
          <div class="flex gap-2">
            <Input v-model="privateKeyPath" placeholder="C:\Users\...\id_ed25519" class="font-mono" />
            <Button variant="outline" @click="pickKeyFile">
              <KeyRound class="h-3.5 w-3.5" />
              <span>选择</span>
            </Button>
          </div>
        </div>

        <div v-if="authType !== 'agent'" class="space-y-1">
          <label class="font-medium text-foreground">
            {{ authType === 'password' ? 'SSH 密码' : '私钥 Passphrase（无则留空）' }}
          </label>
          <Input
            v-model="secret"
            type="password"
            :placeholder="selectedId ? '已保存凭据（留空表示保持不变）' : '输入密码'"
          />
        </div>

        <div class="rounded border border-border bg-muted/40 px-3 py-2 text-[11px] text-muted-foreground">
          <div class="flex items-center justify-between gap-2">
            <span class="flex items-center gap-1.5 shrink-0">
              <Server class="h-3.5 w-3.5" />
              <span>Host Key 指纹（TOFU 防中间人校验）</span>
            </span>
            <code class="truncate font-mono text-[10px] text-foreground">
              {{ hostFingerprint || '首次测试或连接时确认' }}
            </code>
          </div>
        </div>

        <!-- Test Result Banner -->
        <div
          v-if="testResult"
          class="rounded-md border px-3 py-2.5 text-xs space-y-2"
          :class="
            testResult.ok
              ? 'border-emerald-200 bg-emerald-50 text-emerald-800'
              : 'border-red-200 bg-red-50 text-red-700'
          "
        >
          <div class="flex items-center gap-1.5 font-medium">
            <CheckCircle2 v-if="testResult.ok" class="h-4 w-4 shrink-0" />
            <AlertCircle v-else class="h-4 w-4 shrink-0" />
            <span>{{ testResult.message }}</span>
          </div>
          <div
            v-if="testResult.ok && testResult.requires_fingerprint_trust && testResult.host_fingerprint"
            class="flex flex-wrap items-center justify-between gap-2 border-t border-emerald-200 pt-2"
          >
            <div class="font-mono text-[10px]">
              {{ testResult.key_type }} · {{ testResult.host_fingerprint }}
            </div>
            <Button variant="default" size="sm" @click="trustFingerprint">
              <ShieldCheck class="h-3.5 w-3.5" />
              <span>信任并保存主机指纹</span>
            </Button>
          </div>
        </div>
      </div>
    </div>

    <template #footer>
      <Button variant="outline" @click="open = false">关闭</Button>
      <Button variant="outline" :disabled="saving || testing" @click="handleSaveAndTest">
        <Wifi class="h-3.5 w-3.5" />
        <span>{{ testing ? '测试中...' : '保存并测试连接' }}</span>
      </Button>
      <Button variant="default" :disabled="saving" @click="handleSave">
        {{ saving ? '保存中...' : '保存' }}
      </Button>
    </template>
  </Dialog>

  <!-- Secondary Confirmation Dialog for Server Deletion -->
  <Dialog
    v-model:open="deleteDialogOpen"
    title="确认删除 SSH 服务器"
    description="删除后无法恢复；已绑定该服务器的环境需要重新指定目标服务器"
    max-width-class="max-w-sm"
  >
    <div v-if="deleteTarget" class="space-y-1.5 text-xs">
      <div>服务器名称：<strong>{{ deleteTarget.name }}</strong></div>
      <div class="font-mono text-[11px] text-muted-foreground">
        {{ deleteTarget.username }}@{{ deleteTarget.host }}:{{ deleteTarget.port }}
      </div>
    </div>
    <template #footer>
      <Button variant="outline" @click="deleteDialogOpen = false">取消</Button>
      <Button variant="destructive" :disabled="deleting" @click="confirmDeleteServer">
        {{ deleting ? '删除中...' : '确认删除' }}
      </Button>
    </template>
  </Dialog>
</template>

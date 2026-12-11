<script setup lang="ts">
import { ref, watch } from 'vue'
import { save as saveFileDialog } from '@tauri-apps/plugin-dialog'
import { AlertCircle, Check, Copy, Download, Loader2, Upload } from 'lucide-vue-next'
import Dialog from '@/components/ui/Dialog.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Checkbox from '@/components/ui/Checkbox.vue'
import { api } from '@/lib/api'
import type { ImportSummary } from '@/types/ipc'

const open = defineModel<boolean>('open', { required: true })

const emit = defineEmits<{
  (e: 'imported'): void
}>()

const tab = ref<'export' | 'import'>('export')

// Export state
const exportMode = ref<'masked' | 'encrypted' | 'plaintext'>('encrypted')
const exportPassphrase = ref('')
const confirmPlaintext = ref(false)
const exportedJson = ref('')
const exporting = ref(false)
const savingFile = ref(false)
const savedFilePath = ref<string | null>(null)
const copied = ref(false)
const exportError = ref<string | null>(null)

// Import state
const importJson = ref('')
const importPassphrase = ref('')
const mergeStrategy = ref<'upsert' | 'skip_existing'>('upsert')
const importing = ref(false)
const importSummary = ref<ImportSummary | null>(null)
const importError = ref<string | null>(null)

watch(open, (val) => {
  if (!val) return
  exportError.value = null
  importError.value = null
  importSummary.value = null
  savedFilePath.value = null
  copied.value = false
})

async function handleExport() {
  exportError.value = null
  savedFilePath.value = null
  if (exportMode.value === 'plaintext' && !confirmPlaintext.value) {
    exportError.value = '请先勾选确认导出明文密码'
    return
  }
  exporting.value = true
  try {
    exportedJson.value = await api.exportConfigJson(
      exportMode.value,
      exportMode.value === 'encrypted' ? exportPassphrase.value : null,
    )
  } catch (err) {
    exportError.value = String(err)
  } finally {
    exporting.value = false
  }
}

async function copyJson() {
  await navigator.clipboard.writeText(exportedJson.value)
  copied.value = true
  setTimeout(() => {
    copied.value = false
  }, 1500)
}

async function downloadJson() {
  if (!exportedJson.value) return
  exportError.value = null
  savedFilePath.value = null
  savingFile.value = true
  try {
    const filePath = await saveFileDialog({
      title: '保存 FE Packing 配置文件',
      defaultPath: `fe-packing-config-${new Date().toISOString().slice(0, 10)}.json`,
      filters: [{ name: 'JSON 配置文件', extensions: ['json'] }],
    })
    if (!filePath) return
    await api.saveExportJsonFile(filePath, exportedJson.value)
    savedFilePath.value = filePath
  } catch (err) {
    exportError.value = String(err)
  } finally {
    savingFile.value = false
  }
}

function handleFileInput(evt: Event) {
  const input = evt.target as HTMLInputElement
  const file = input.files?.[0]
  if (!file) return
  const reader = new FileReader()
  reader.onload = () => {
    importJson.value = String(reader.result ?? '')
  }
  reader.readAsText(file)
}

async function handleImport() {
  importError.value = null
  importSummary.value = null
  if (!importJson.value.trim()) {
    importError.value = '请先粘贴配置 JSON 或选择配置文件'
    return
  }
  importing.value = true
  try {
    const res = await api.importConfigJson(
      importJson.value,
      importPassphrase.value.trim() ? importPassphrase.value : null,
      mergeStrategy.value,
    )
    importSummary.value = res
    emit('imported')
  } catch (err) {
    importError.value = String(err)
  } finally {
    importing.value = false
  }
}
</script>

<template>
  <Dialog
    v-model:open="open"
    title="配置快速导入 / 导出"
    description="在多台电脑或备份之间迁移项目、环境与 SSH 服务器配置"
    max-width-class="max-w-2xl"
  >
    <div class="space-y-4 text-xs">
      <!-- Tabs -->
      <div class="flex gap-1 rounded-md border border-border bg-muted p-0.5 w-fit">
        <button
          type="button"
          class="flex items-center gap-1.5 rounded px-3 py-1.5 font-medium cursor-pointer"
          :class="tab === 'export' ? 'bg-card text-foreground shadow-2xs' : 'text-muted-foreground'"
          @click="tab = 'export'"
        >
          <Download class="h-3.5 w-3.5" />
          <span>导出配置</span>
        </button>
        <button
          type="button"
          class="flex items-center gap-1.5 rounded px-3 py-1.5 font-medium cursor-pointer"
          :class="tab === 'import' ? 'bg-card text-foreground shadow-2xs' : 'text-muted-foreground'"
          @click="tab = 'import'"
        >
          <Upload class="h-3.5 w-3.5" />
          <span>导入配置</span>
        </button>
      </div>

      <!-- Export Panel -->
      <div v-if="tab === 'export'" class="space-y-3">
        <div
          v-if="exportError"
          class="flex items-start gap-2 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-red-700"
        >
          <AlertCircle class="mt-0.5 h-4 w-4 shrink-0" />
          <span>{{ exportError }}</span>
        </div>

        <div class="space-y-1.5">
          <label class="font-medium text-foreground">凭据导出模式</label>
          <select
            v-model="exportMode"
            class="h-8 w-full rounded-md border border-input bg-card px-2.5 text-xs text-foreground"
          >
            <option value="encrypted">口令加密导出（推荐，含加密后的 SSH 密码，可跨机直接导入）</option>
            <option value="masked">脱敏导出（仅导出主机/账号/项目，不含密码）</option>
            <option value="plaintext">明文便携导出（直接包含明文密码，请妥善保管文件）</option>
          </select>
        </div>

        <div v-if="exportMode === 'encrypted'" class="space-y-1">
          <label class="font-medium text-foreground">设置导出加密口令</label>
          <Input
            v-model="exportPassphrase"
            type="password"
            placeholder="输入加密口令（导入时需输入同一口令）"
          />
        </div>

        <div
          v-if="exportMode === 'plaintext'"
          class="flex items-center gap-2 rounded border border-amber-200 bg-amber-50 px-3 py-2 text-amber-800"
        >
          <Checkbox v-model="confirmPlaintext" />
          <span>我已知晓导出的 JSON 将包含明文 SSH 密码，并会妥善保管</span>
        </div>

        <div class="flex items-center gap-2">
          <Button variant="default" :disabled="exporting" @click="handleExport">
            <Loader2 v-if="exporting" class="h-3.5 w-3.5 animate-spin" />
            <span>{{ exporting ? '加密生成中...' : '生成配置 JSON' }}</span>
          </Button>
          <Button v-if="exportedJson" variant="outline" @click="copyJson">
            <Check v-if="copied" class="h-3.5 w-3.5 text-emerald-600" />
            <Copy v-else class="h-3.5 w-3.5" />
            <span>{{ copied ? '已复制' : '复制 JSON' }}</span>
          </Button>
          <Button v-if="exportedJson" variant="outline" :disabled="savingFile" @click="downloadJson">
            <Loader2 v-if="savingFile" class="h-3.5 w-3.5 animate-spin" />
            <Download v-else class="h-3.5 w-3.5" />
            <span>{{ savingFile ? '保存中...' : '保存 .json 文件' }}</span>
          </Button>
        </div>

        <div
          v-if="savedFilePath"
          class="rounded-md border border-emerald-200 bg-emerald-50 px-3 py-2 text-emerald-800 break-all"
        >
          已保存到：<code class="font-mono text-[11px]">{{ savedFilePath }}</code>
        </div>

        <textarea
          v-if="exportedJson"
          :value="exportedJson"
          readonly
          rows="10"
          class="w-full rounded-md border border-border bg-muted/40 p-2.5 font-mono text-[11px] text-foreground focus:outline-none"
        />
      </div>

      <!-- Import Panel -->
      <div v-else class="space-y-3">
        <div
          v-if="importError"
          class="flex items-start gap-2 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-red-700"
        >
          <AlertCircle class="mt-0.5 h-4 w-4 shrink-0" />
          <span>{{ importError }}</span>
        </div>

        <div class="grid grid-cols-2 gap-3">
          <div class="space-y-1">
            <label class="font-medium text-foreground">冲突合并策略</label>
            <select
              v-model="mergeStrategy"
              class="h-8 w-full rounded-md border border-input bg-card px-2.5 text-xs text-foreground"
            >
              <option value="upsert">覆盖更新同 ID / 同路径配置</option>
              <option value="skip_existing">仅新增，跳过已存在项</option>
            </select>
          </div>

          <div class="space-y-1">
            <label class="font-medium text-foreground">解密口令（仅加密导出包需要）</label>
            <Input
              v-model="importPassphrase"
              type="password"
              placeholder="加密导出 JSON 填写口令；FinalShell 数组留空即可"
            />
          </div>
        </div>

        <div class="space-y-1.5">
          <div class="flex items-center justify-between">
            <label class="font-medium text-foreground">
              粘贴配置 JSON 或选择文件（支持 FE Packing 导出包 / FinalShell 服务器数组 JSON）
            </label>
            <label class="cursor-pointer text-primary hover:underline">
              选择 .json 文件
              <input type="file" accept=".json,application/json" class="hidden" @change="handleFileInput" />
            </label>
          </div>
          <textarea
            v-model="importJson"
            rows="9"
            placeholder='{"schema_version": 1, ...} 或 [{"name": "207-内部测试", "host": "...", ...}]'
            class="w-full rounded-md border border-input bg-card p-2.5 font-mono text-[11px] text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
          />
        </div>

        <div
          v-if="importSummary"
          class="rounded-md border border-emerald-200 bg-emerald-50 px-3 py-2.5 text-emerald-800"
        >
          导入完成：服务器 +{{ importSummary.servers_added }} / 更新 {{ importSummary.servers_updated }} / 跳过 {{ importSummary.servers_skipped }}；
          项目 +{{ importSummary.projects_added }} / 更新 {{ importSummary.projects_updated }} / 跳过 {{ importSummary.projects_skipped }}；
          环境 +{{ importSummary.environments_added }} / 更新 {{ importSummary.environments_updated }} / 跳过 {{ importSummary.environments_skipped }}。
        </div>

        <Button variant="default" :disabled="importing" @click="handleImport">
          <Loader2 v-if="importing" class="h-3.5 w-3.5 animate-spin" />
          <span>{{ importing ? '导入中...' : '执行导入（密码将使用本机 DPAPI 重新加密入库）' }}</span>
        </Button>
      </div>
    </div>

    <template #footer>
      <Button variant="outline" @click="open = false">关闭</Button>
    </template>
  </Dialog>
</template>

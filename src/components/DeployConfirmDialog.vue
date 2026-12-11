<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Rocket, RotateCcw, ShieldAlert } from 'lucide-vue-next'
import Dialog from '@/components/ui/Dialog.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Badge from '@/components/ui/Badge.vue'
import type {
  ArtifactRecord,
  EnvironmentRecord,
  ProjectRecord,
  ServerProfile,
} from '@/types/ipc'

const open = defineModel<boolean>('open', { required: true })

const props = defineProps<{
  mode: 'deploy' | 'rollback'
  project: ProjectRecord | null
  environment: EnvironmentRecord | null
  server: ServerProfile | null
  artifact: ArtifactRecord | null
}>()

const emit = defineEmits<{
  (e: 'confirm'): void
}>()

const confirmInput = ref('')

watch(open, (val) => {
  if (val) confirmInput.value = ''
})

const needsTypedConfirm = computed(() => !!props.environment?.is_prod)

const canSubmit = computed(() => {
  if (!props.environment) return false
  if (!needsTypedConfirm.value) return true
  return confirmInput.value.trim() === props.environment.display_name.trim()
})
</script>

<template>
  <Dialog
    v-model:open="open"
    :title="mode === 'deploy' ? '确认部署到目标环境' : '确认回滚到上一版本'"
    :description="
      mode === 'deploy'
        ? '请核对以下部署摘要。上传期间不触碰线上目录，校验通过后执行目录切换并保留 -bak'
        : '将保留当前问题版本至 -failed-* 目录，并将 -bak 恢复为正式目录'
    "
    max-width-class="max-w-lg"
  >
    <div v-if="project && environment" class="space-y-3 text-xs">
      <div
        v-if="environment.is_prod"
        class="flex items-start gap-2 rounded-md border border-amber-300 bg-amber-50 p-3 text-amber-900"
      >
        <ShieldAlert class="mt-0.5 h-4 w-4 shrink-0 text-amber-600" />
        <div>
          <div class="font-semibold">当前目标已标记为「正式环境」</div>
          <div class="mt-0.5 text-[11px]">
            请务必二次核对项目、Commit SHA 与远端目录路径后再放行。
          </div>
        </div>
      </div>

      <div class="divide-y divide-border rounded-md border border-border bg-muted/30">
        <div class="flex justify-between px-3 py-2">
          <span class="text-muted-foreground">项目</span>
          <span class="font-medium text-foreground">{{ project.name }}</span>
        </div>
        <div class="flex justify-between px-3 py-2">
          <span class="text-muted-foreground">环境 / 脚本</span>
          <span class="font-medium text-foreground">
            {{ environment.display_name }}
            <Badge variant="outline" class="ml-1 font-mono">{{ environment.script_name }}</Badge>
          </span>
        </div>
        <div v-if="mode === 'deploy' && artifact" class="flex justify-between px-3 py-2">
          <span class="text-muted-foreground">分支 / Commit SHA</span>
          <span class="font-mono font-medium text-foreground">
            {{ artifact.branch }} @ {{ artifact.commit_sha.slice(0, 12) }}
          </span>
        </div>
        <div v-if="mode === 'rollback'" class="flex justify-between px-3 py-2">
          <span class="text-muted-foreground">回滚目标版本 (-bak)</span>
          <span class="font-mono font-medium text-foreground">
            {{ environment.last_remote_status?.previous?.release?.commit_short_sha ?? '已有 -bak 目录' }}
          </span>
        </div>
        <div class="flex justify-between px-3 py-2">
          <span class="text-muted-foreground">SSH 目标</span>
          <span class="font-mono text-foreground">
            {{ server ? `${server.username}@${server.host}:${server.port}` : '—' }}
          </span>
        </div>
        <div class="flex flex-col gap-1 px-3 py-2">
          <span class="text-muted-foreground">远端正式目录</span>
          <code class="font-mono text-[11px] text-foreground break-all">
            {{ environment.remote_dir }}
          </code>
        </div>
      </div>

      <div v-if="needsTypedConfirm" class="space-y-1.5 pt-1">
        <label class="font-medium text-foreground">
          请输入环境名称 <code class="font-mono text-amber-700">{{ environment.display_name }}</code> 以确认操作
        </label>
        <Input v-model="confirmInput" :placeholder="environment.display_name" />
      </div>
    </div>

    <template #footer>
      <Button variant="outline" @click="open = false">取消</Button>
      <Button
        :variant="environment?.is_prod ? 'destructive' : 'default'"
        :disabled="!canSubmit"
        @click="
          () => {
            open = false
            emit('confirm')
          }
        "
      >
        <Rocket v-if="mode === 'deploy'" class="h-3.5 w-3.5" />
        <RotateCcw v-else class="h-3.5 w-3.5" />
        <span>{{ mode === 'deploy' ? '确认开始部署' : '确认立即回滚' }}</span>
      </Button>
    </template>
  </Dialog>
</template>

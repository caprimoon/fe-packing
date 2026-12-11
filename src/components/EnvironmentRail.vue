<script setup lang="ts">
import { ref } from 'vue'
import { GitBranch, Layers, Settings2, RefreshCw, ShieldAlert, Trash2 } from 'lucide-vue-next'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Dialog from '@/components/ui/Dialog.vue'
import type { EnvironmentRecord, ProjectRecord, ServerProfile } from '@/types/ipc'
import { formatTime } from '@/lib/utils'

const props = defineProps<{
  project: ProjectRecord | null
  environments: EnvironmentRecord[]
  selectedEnvironmentId: string | null
  servers: ServerProfile[]
}>()

const emit = defineEmits<{
  (e: 'select-env', envId: string): void
  (e: 'edit-env', env: EnvironmentRecord): void
  (e: 'rescan-project', project: ProjectRecord): void
  (e: 'delete-project', project: ProjectRecord): void
}>()

const confirmDeleteOpen = ref(false)

function serverName(serverId: string | null): string {
  if (!serverId) return '未绑定服务器'
  return props.servers.find((s) => s.id === serverId)?.name ?? '未知服务器'
}
</script>

<template>
  <aside class="flex w-56 shrink-0 flex-col border-r border-border bg-card/70">
    <div class="flex items-center justify-between border-b border-border px-3 py-2.5">
      <div class="flex items-center gap-1.5 text-xs font-semibold text-foreground">
        <Layers class="h-3.5 w-3.5 text-primary" />
        <span>打包环境</span>
      </div>
      <div v-if="project" class="flex items-center gap-1">
        <Button
          variant="ghost"
          size="sm"
          class="h-6 px-1.5 text-[11px]"
          title="重新扫描 package.json 勾选构建脚本"
          @click="emit('rescan-project', project)"
        >
          <RefreshCw class="h-3 w-3" />
          <span>重扫</span>
        </Button>
        <Button
          variant="ghost"
          size="sm"
          class="h-6 px-1.5 text-destructive hover:text-destructive"
          title="移除此项目配置（不删除本地源码）"
          @click="confirmDeleteOpen = true"
        >
          <Trash2 class="h-3 w-3" />
        </Button>
      </div>
    </div>

    <div v-if="project" class="border-b border-border bg-muted/40 px-3 py-2 text-[11px] text-muted-foreground">
      <div class="flex items-center justify-between">
        <span>包管理器</span>
        <Badge variant="outline" class="font-mono uppercase">{{ project.package_manager }}</Badge>
      </div>
    </div>

    <div class="flex-1 overflow-y-auto p-2 space-y-1.5">
      <div
        v-if="!project"
        class="px-3 py-8 text-center text-xs text-muted-foreground"
      >
        请在最左侧选择项目
      </div>

      <div
        v-else-if="environments.length === 0"
        class="px-3 py-8 text-center text-xs text-muted-foreground"
      >
        当前项目未勾选任何构建脚本，请点击「重扫」勾选
      </div>

      <div
        v-for="env in environments"
        :key="env.id"
        role="button"
        tabindex="0"
        class="group relative rounded-md border p-2.5 transition-all cursor-pointer"
        :class="
          env.id === selectedEnvironmentId
            ? 'border-primary bg-accent/60 shadow-2xs'
            : 'border-border bg-card hover:border-primary/40 hover:bg-muted/50'
        "
        @click="emit('select-env', env.id)"
      >
        <div class="flex items-start justify-between gap-1.5">
          <div class="min-w-0 flex-1">
            <div class="truncate text-xs font-semibold text-foreground" :title="env.display_name">
              {{ env.display_name }}
            </div>
            <div class="mt-1 flex flex-wrap items-center gap-1 font-mono text-[11px] text-muted-foreground">
              <span>{{ env.script_name }}</span>
              <span
                v-if="env.default_branch"
                class="inline-flex items-center gap-0.5 rounded bg-muted px-1 py-0.5 text-[10px] text-foreground"
                :title="`默认分支: ${env.default_branch}`"
              >
                <GitBranch class="h-2.5 w-2.5 text-primary" />
                {{ env.default_branch }}
              </span>
            </div>
          </div>

          <button
            type="button"
            class="shrink-0 rounded p-1 text-muted-foreground opacity-70 hover:bg-secondary hover:text-foreground group-hover:opacity-100 cursor-pointer"
            title="编辑环境与目标服务器"
            @click.stop="emit('edit-env', env)"
          >
            <Settings2 class="h-3.5 w-3.5" />
          </button>
        </div>

        <div class="mt-2 flex items-center justify-between gap-2 text-[10px] text-muted-foreground">
          <span class="truncate">{{ serverName(env.server_id) }}</span>
          <div class="flex shrink-0 items-center gap-1">
            <span v-if="env.last_remote_status?.current?.release" class="font-mono text-primary">
              {{ env.last_remote_status.current.release.commit_short_sha }}
            </span>
            <Badge
              v-if="env.is_prod"
              variant="warning"
              class="shrink-0 whitespace-nowrap px-1 py-0 text-[10px]"
            >
              <ShieldAlert class="h-2.5 w-2.5" />
              正式
            </Badge>
          </div>
        </div>
        <div v-if="env.last_checked_at" class="mt-0.5 text-[10px] text-muted-foreground/80">
          确认: {{ formatTime(env.last_checked_at) }}
        </div>
      </div>
    </div>

    <Dialog
      v-model:open="confirmDeleteOpen"
      title="确认移除项目"
      description="仅从 FE Packing 配置列表中移除，不会删除你磁盘上的前端源码目录"
      max-width-class="max-w-sm"
    >
      <div v-if="project" class="text-xs space-y-1.5">
        <div>项目名称：<strong>{{ project.name }}</strong></div>
        <div class="font-mono text-[11px] text-muted-foreground break-all">{{ project.repo_path }}</div>
      </div>
      <template #footer>
        <Button variant="outline" @click="confirmDeleteOpen = false">取消</Button>
        <Button
          variant="destructive"
          @click="
            () => {
              confirmDeleteOpen = false
              if (project) emit('delete-project', project)
            }
          "
        >
          确认移除
        </Button>
      </template>
    </Dialog>
  </aside>
</template>

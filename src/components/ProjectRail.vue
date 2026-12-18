<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Check, CheckCircle2, CheckSquare, FolderGit2, Loader2, Pin, Plus, Trash2, XCircle } from 'lucide-vue-next'
import Button from '@/components/ui/Button.vue'
import Dialog from '@/components/ui/Dialog.vue'
import Checkbox from '@/components/ui/Checkbox.vue'
import type { DevServerStatus, ProjectRecord, ProjectRunningSummary } from '@/types/ipc'
import { isUnboundRepoPath } from '@/lib/utils'

const props = defineProps<{
  projects: ProjectRecord[]
  selectedProjectId: string | null
  runningByProject?: Record<string, ProjectRunningSummary>
  devStatusByProject?: Record<string, DevServerStatus>
}>()

const emit = defineEmits<{
  (e: 'select-project', projectId: string): void
  (e: 'open-add-project'): void
  (e: 'toggle-pin', project: ProjectRecord): void
  (e: 'delete-projects', projects: ProjectRecord[]): void
}>()

const batchMode = ref(false)
const selectedBatchIds = ref<string[]>([])
const confirmBatchDeleteOpen = ref(false)

watch(
  () => props.projects,
  (list) => {
    const valid = new Set(list.map((p) => p.id))
    selectedBatchIds.value = selectedBatchIds.value.filter((id) => valid.has(id))
    if (list.length === 0) {
      batchMode.value = false
    }
  },
)

const allSelected = computed(
  () => props.projects.length > 0 && selectedBatchIds.value.length === props.projects.length,
)

const selectedBatchProjects = computed(() => {
  const idSet = new Set(selectedBatchIds.value)
  return props.projects.filter((p) => idSet.has(p.id))
})

function toggleBatchMode() {
  batchMode.value = !batchMode.value
  selectedBatchIds.value = []
}

function toggleBatchItem(projectId: string) {
  if (selectedBatchIds.value.includes(projectId)) {
    selectedBatchIds.value = selectedBatchIds.value.filter((id) => id !== projectId)
  } else {
    selectedBatchIds.value = [...selectedBatchIds.value, projectId]
  }
}

function handleToggleAll(checked: boolean) {
  if (checked) {
    selectedBatchIds.value = props.projects.map((p) => p.id)
  } else {
    selectedBatchIds.value = []
  }
}

function confirmBatchDelete() {
  const targets = selectedBatchProjects.value
  confirmBatchDeleteOpen.value = false
  if (targets.length === 0) return
  emit('delete-projects', targets)
  selectedBatchIds.value = []
  batchMode.value = false
}

const projectSections = computed(() => {
  const pinned = props.projects.filter((p) => p.pinned)
  const unpinned = props.projects.filter((p) => !p.pinned)
  const sections: Array<{ key: string; pinnedGroup: boolean; items: ProjectRecord[] }> = []
  if (pinned.length > 0) {
    sections.push({ key: 'pinned', pinnedGroup: true, items: pinned })
  }
  if (unpinned.length > 0) {
    sections.push({ key: 'unpinned', pinnedGroup: false, items: unpinned })
  }
  return sections
})
</script>

<template>
  <aside class="flex w-52 shrink-0 flex-col border-r border-border bg-card">
    <div class="flex items-center justify-between border-b border-border px-3 py-2.5">
      <div class="flex items-center gap-1.5 text-xs font-semibold text-foreground">
        <FolderGit2 class="h-3.5 w-3.5 text-primary" />
        <span>项目列表 ({{ projects.length }})</span>
      </div>
      <div class="flex items-center gap-1">
        <button
          v-if="projects.length > 0"
          type="button"
          class="inline-flex h-6 w-6 items-center justify-center rounded border transition-colors cursor-pointer"
          :class="
            batchMode
              ? 'border-primary bg-primary/10 text-primary'
              : 'border-border bg-muted/60 text-muted-foreground hover:bg-secondary hover:text-foreground'
          "
          :title="batchMode ? '退出批量删除模式' : '批量管理 / 批量删除项目'"
          @click="toggleBatchMode"
        >
          <CheckSquare class="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          class="inline-flex h-6 w-6 items-center justify-center rounded border border-border bg-muted/60 text-muted-foreground hover:bg-secondary hover:text-foreground cursor-pointer"
          title="添加前端项目"
          @click="emit('open-add-project')"
        >
          <Plus class="h-3.5 w-3.5" />
        </button>
      </div>
    </div>

    <!-- Batch Delete Action Bar -->
    <div
      v-if="batchMode"
      class="flex items-center justify-between gap-1.5 border-b border-border bg-muted/60 px-2.5 py-1.5 text-[11px]"
    >
      <label class="flex items-center gap-1.5 cursor-pointer select-none text-foreground">
        <Checkbox :model-value="allSelected" @update:model-value="handleToggleAll" />
        <span>已选 {{ selectedBatchIds.length }}/{{ projects.length }}</span>
      </label>
      <div class="flex items-center gap-1">
        <button
          type="button"
          class="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[11px] font-medium transition-colors cursor-pointer disabled:cursor-not-allowed disabled:opacity-40"
          :class="
            selectedBatchIds.length > 0
              ? 'bg-destructive text-destructive-foreground hover:bg-destructive/90'
              : 'bg-muted text-muted-foreground'
          "
          :disabled="selectedBatchIds.length === 0"
          @click="confirmBatchDeleteOpen = true"
        >
          <Trash2 class="h-3 w-3" />
          <span>删除</span>
        </button>
        <button
          type="button"
          class="rounded px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-secondary hover:text-foreground cursor-pointer"
          @click="toggleBatchMode"
        >
          取消
        </button>
      </div>
    </div>

    <div class="flex-1 overflow-y-auto p-2 space-y-1">
      <div
        v-if="projects.length === 0"
        class="px-2 py-8 text-center text-[11px] text-muted-foreground leading-relaxed"
      >
        暂无项目<br />点击右上角「添加项目」
      </div>

      <template v-for="(section, secIdx) in projectSections" :key="section.key">
        <div
          v-if="section.pinnedGroup"
          class="flex items-center gap-1 px-1.5 pb-0.5 pt-0.5 text-[10px] font-medium text-muted-foreground"
        >
          <Pin class="h-2.5 w-2.5 text-primary" />
          <span>已置顶 ({{ section.items.length }})</span>
        </div>
        <div
          v-else-if="secIdx > 0"
          class="my-1.5 border-t border-border/70"
        />

        <div
          v-for="p in section.items"
          :key="p.id"
          role="button"
          tabindex="0"
          class="group flex w-full items-center gap-2 rounded-md border px-2 py-2 text-left transition-all cursor-pointer"
          :class="
            batchMode
              ? selectedBatchIds.includes(p.id)
                ? 'border-destructive/60 bg-destructive/5'
                : 'border-transparent hover:border-border hover:bg-muted/60'
              : p.id === selectedProjectId
                ? 'border-primary bg-accent/70 shadow-2xs'
                : section.pinnedGroup
                  ? 'border-border/60 bg-muted/25 hover:border-border hover:bg-muted/60'
                  : 'border-transparent hover:border-border hover:bg-muted/60'
          "
          @click="batchMode ? toggleBatchItem(p.id) : emit('select-project', p.id)"
          @keydown.enter.prevent="batchMode ? toggleBatchItem(p.id) : emit('select-project', p.id)"
        >
          <span
            v-if="batchMode"
            class="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded border transition-colors"
            :class="
              selectedBatchIds.includes(p.id)
                ? 'border-destructive bg-destructive text-destructive-foreground'
                : 'border-input bg-card'
            "
          >
            <Check v-if="selectedBatchIds.includes(p.id)" class="h-3 w-3 stroke-[2.75]" />
          </span>

          <div
            class="flex h-7 w-7 shrink-0 items-center justify-center overflow-hidden rounded-md border border-border bg-muted/70"
          >
            <img
              v-if="p.icon_data_url"
              :src="p.icon_data_url"
              :alt="p.name"
              class="h-full w-full object-contain p-0.5"
            />
            <span v-else class="text-xs font-bold uppercase text-primary">
              {{ p.name.slice(0, 1) }}
            </span>
          </div>

          <div class="min-w-0 flex-1">
            <div class="flex items-center gap-1.5 min-w-0">
              <div
                class="truncate text-xs font-semibold"
                :class="!batchMode && p.id === selectedProjectId ? 'text-primary' : 'text-foreground'"
                :title="p.name"
              >
                {{ p.name }}
              </div>
              <span
                v-if="runningByProject?.[p.id]"
                class="inline-flex shrink-0 items-center gap-0.5 rounded px-1 py-0.5 text-[10px] font-medium border"
                :class="
                  runningByProject[p.id].state === 'running'
                    ? 'bg-primary/15 text-primary border-primary/30'
                    : runningByProject[p.id].state === 'success'
                      ? 'bg-emerald-500/15 text-emerald-700 border-emerald-400/60'
                      : runningByProject[p.id].state === 'failed'
                        ? 'bg-red-500/15 text-red-700 border-red-400/60'
                        : 'bg-amber-500/15 text-amber-800 border-amber-400/60'
                "
                :title="runningByProject[p.id].tooltip"
              >
                <Loader2 v-if="runningByProject[p.id].state === 'running'" class="h-2.5 w-2.5 animate-spin" />
                <CheckCircle2 v-else-if="runningByProject[p.id].state === 'success'" class="h-2.5 w-2.5" />
                <XCircle v-else-if="runningByProject[p.id].state === 'failed'" class="h-2.5 w-2.5" />
                <span class="max-w-14 truncate">{{ runningByProject[p.id].label }}</span>
              </span>
              <span
                v-if="
                  devStatusByProject?.[p.id] &&
                  (devStatusByProject[p.id].status === 'running' ||
                    devStatusByProject[p.id].status === 'starting')
                "
                class="inline-flex shrink-0 items-center gap-1 rounded border border-emerald-400/60 bg-emerald-500/15 px-1 py-0.5 font-mono text-[10px] font-medium text-emerald-700"
                :title="
                  devStatusByProject[p.id].local_url
                    ? `Dev 运行中：${devStatusByProject[p.id].local_url}`
                    : `Dev 启动中：${devStatusByProject[p.id].script_name}`
                "
              >
                <span class="h-1.5 w-1.5 rounded-full bg-emerald-500 animate-pulse" />
                <span>{{
                  devStatusByProject[p.id].port ? `:${devStatusByProject[p.id].port}` : 'Dev'
                }}</span>
              </span>
            </div>
            <div
              v-if="isUnboundRepoPath(p.repo_path)"
              class="truncate text-[10px] font-medium text-amber-600"
              title="从配置导入后尚未绑定本机项目文件夹"
            >
              未绑定本地目录
            </div>
            <div v-else class="truncate font-mono text-[10px] text-muted-foreground" :title="p.repo_path">
              {{ p.repo_path }}
            </div>
          </div>

          <button
            v-if="!batchMode"
            type="button"
            class="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded transition-all cursor-pointer"
            :class="
              p.pinned
                ? 'text-primary bg-primary/10 hover:bg-primary/20'
                : 'text-muted-foreground opacity-0 group-hover:opacity-100 focus:opacity-100 hover:bg-secondary hover:text-primary'
            "
            :title="p.pinned ? '取消置顶' : '置顶项目'"
            @click.stop="emit('toggle-pin', p)"
          >
            <Pin class="h-3 w-3" :class="p.pinned ? 'fill-primary/25' : ''" />
          </button>
        </div>
      </template>
    </div>

    <Dialog
      v-model:open="confirmBatchDeleteOpen"
      title="确认批量移除项目"
      description="仅从 FE Packing 配置列表及本地归档缓存中移除，不会删除磁盘上的前端源码目录"
      max-width-class="max-w-sm"
    >
      <div class="space-y-2 text-xs">
        <div>
          即将移除以下 <strong>{{ selectedBatchProjects.length }}</strong> 个项目：
        </div>
        <div class="max-h-44 overflow-y-auto rounded border border-border bg-muted/40 p-2 space-y-1">
          <div
            v-for="p in selectedBatchProjects"
            :key="p.id"
            class="flex items-center justify-between gap-2 text-[11px]"
          >
            <span class="truncate font-medium text-foreground">{{ p.name }}</span>
            <span class="truncate max-w-36 font-mono text-[10px] text-muted-foreground">
              {{ isUnboundRepoPath(p.repo_path) ? '未绑定目录' : p.repo_path }}
            </span>
          </div>
        </div>
      </div>
      <template #footer>
        <Button variant="outline" @click="confirmBatchDeleteOpen = false">取消</Button>
        <Button variant="destructive" @click="confirmBatchDelete">
          确认移除 ({{ selectedBatchProjects.length }} 项)
        </Button>
      </template>
    </Dialog>
  </aside>
</template>

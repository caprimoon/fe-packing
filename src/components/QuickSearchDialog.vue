<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Search, FolderGit2, Layers } from 'lucide-vue-next'
import Dialog from '@/components/ui/Dialog.vue'
import type { EnvironmentRecord, ProjectRecord } from '@/types/ipc'

const open = defineModel<boolean>('open', { required: true })

const props = defineProps<{
  projects: ProjectRecord[]
  environmentsByProject: Record<string, EnvironmentRecord[]>
}>()

const emit = defineEmits<{
  (e: 'jump', payload: { projectId: string; environmentId?: string }): void
}>()

const query = ref('')

watch(open, (val) => {
  if (val) query.value = ''
})

const items = computed(() => {
  const q = query.value.trim().toLowerCase()
  const list: Array<{
    key: string
    kind: 'project' | 'env'
    title: string
    subtitle: string
    projectId: string
    environmentId?: string
  }> = []

  for (const p of props.projects) {
    if (!q || p.name.toLowerCase().includes(q) || p.repo_path.toLowerCase().includes(q)) {
      list.push({
        key: `p:${p.id}`,
        kind: 'project',
        title: p.name,
        subtitle: p.repo_path,
        projectId: p.id,
      })
    }
    const envs = props.environmentsByProject[p.id] ?? []
    for (const env of envs) {
      const hay = `${p.name} ${env.display_name} ${env.script_name}`.toLowerCase()
      if (!q || hay.includes(q)) {
        list.push({
          key: `e:${env.id}`,
          kind: 'env',
          title: `${p.name} / ${env.display_name}`,
          subtitle: `${env.script_name}${env.remote_dir ? ` -> ${env.remote_dir}` : ''}`,
          projectId: p.id,
          environmentId: env.id,
        })
      }
    }
  }
  return list
})
</script>

<template>
  <Dialog
    v-model:open="open"
    title="快速定位项目与环境"
    description="支持按项目名、环境备注或 npm script 关键词过滤"
    max-width-class="max-w-xl"
  >
    <div class="space-y-3">
      <div class="relative flex items-center">
        <Search class="pointer-events-none absolute left-2.5 h-4 w-4 text-muted-foreground" />
        <input
          v-model="query"
          type="text"
          autofocus
          placeholder="输入关键词，例如 207 / digital-factory-web..."
          class="h-9 w-full rounded-md border border-input bg-card pl-8 pr-3 text-xs text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
        />
      </div>

      <div class="max-h-72 overflow-y-auto divide-y divide-border rounded-md border border-border">
        <div v-if="items.length === 0" class="py-8 text-center text-xs text-muted-foreground">
          没有匹配的项目或环境
        </div>
        <button
          v-for="item in items"
          :key="item.key"
          type="button"
          class="flex w-full items-center gap-3 px-3.5 py-2.5 text-left text-xs hover:bg-muted/60 cursor-pointer"
          @click="
            () => {
              emit('jump', { projectId: item.projectId, environmentId: item.environmentId })
              open = false
            }
          "
        >
          <FolderGit2 v-if="item.kind === 'project'" class="h-4 w-4 shrink-0 text-primary" />
          <Layers v-else class="h-4 w-4 shrink-0 text-muted-foreground" />
          <div class="min-w-0 flex-1">
            <div class="font-medium text-foreground truncate">{{ item.title }}</div>
            <div class="truncate font-mono text-[10px] text-muted-foreground">{{ item.subtitle }}</div>
          </div>
        </button>
      </div>
    </div>
  </Dialog>
</template>

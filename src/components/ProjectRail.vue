<script setup lang="ts">
import { computed } from 'vue'
import { FolderGit2, Pin, Plus } from 'lucide-vue-next'
import type { ProjectRecord } from '@/types/ipc'

const props = defineProps<{
  projects: ProjectRecord[]
  selectedProjectId: string | null
}>()

const emit = defineEmits<{
  (e: 'select-project', projectId: string): void
  (e: 'open-add-project'): void
  (e: 'toggle-pin', project: ProjectRecord): void
}>()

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
      <button
        type="button"
        class="inline-flex h-6 w-6 items-center justify-center rounded border border-border bg-muted/60 text-muted-foreground hover:bg-secondary hover:text-foreground cursor-pointer"
        title="添加前端项目"
        @click="emit('open-add-project')"
      >
        <Plus class="h-3.5 w-3.5" />
      </button>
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
            p.id === selectedProjectId
              ? 'border-primary bg-accent/70 shadow-2xs'
              : section.pinnedGroup
                ? 'border-border/60 bg-muted/25 hover:border-border hover:bg-muted/60'
                : 'border-transparent hover:border-border hover:bg-muted/60'
          "
          @click="emit('select-project', p.id)"
          @keydown.enter.prevent="emit('select-project', p.id)"
        >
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
            <div
              class="truncate text-xs font-semibold"
              :class="p.id === selectedProjectId ? 'text-primary' : 'text-foreground'"
              :title="p.name"
            >
              {{ p.name }}
            </div>
            <div class="truncate font-mono text-[10px] text-muted-foreground" :title="p.repo_path">
              {{ p.repo_path }}
            </div>
          </div>

          <button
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
  </aside>
</template>

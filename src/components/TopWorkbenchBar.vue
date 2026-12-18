<script setup lang="ts">
import {
  Bell,
  FolderPlus,
  HardDrive,
  Play,
  Rocket,
  Search,
  Server,
  ArrowLeftRight,
} from 'lucide-vue-next'
import Button from '@/components/ui/Button.vue'
import appIconUrl from '@/assets/app-icon.png'

defineProps<{
  systemNotificationsEnabled: boolean
  wecomEnabled: boolean
  appVersion: string
  hasUpdate: boolean
  workMode: 'release' | 'dev'
  runningDevCount: number
}>()

defineEmits<{
  (e: 'update:workMode', mode: 'release' | 'dev'): void
  (e: 'open-add-project'): void
  (e: 'open-servers'): void
  (e: 'open-import-export'): void
  (e: 'open-quick-search'): void
  (e: 'open-notification-settings'): void
  (e: 'open-updates'): void
  (e: 'open-storage'): void
}>()
</script>

<template>
  <header class="flex h-12 shrink-0 items-center justify-between gap-3 border-b border-border bg-card px-4">
    <!-- Left: Brand -->
    <div class="flex items-center gap-2.5">
      <img
        :src="appIconUrl"
        alt="FE Packing"
        class="h-7 w-7 rounded-md shadow-2xs select-none"
        draggable="false"
      />
      <div class="flex items-center gap-2">
        <span class="text-xs font-semibold tracking-tight text-foreground">FE Packing</span>
        <span class="text-[11px] text-muted-foreground">前端构建与发布工作台</span>
        <button
          type="button"
          class="inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 font-mono text-[10px] font-medium transition-colors cursor-pointer"
          :class="
            hasUpdate
              ? 'border-emerald-300 bg-emerald-50 text-emerald-700 hover:bg-emerald-100'
              : 'border-border bg-muted/70 text-muted-foreground hover:bg-secondary hover:text-foreground'
          "
          title="查看版本信息、在线更新与更新日志"
          @click="$emit('open-updates')"
        >
          <span>v{{ appVersion }}</span>
          <span v-if="hasUpdate" class="inline-flex items-center gap-1 font-sans text-emerald-700">
            <span class="h-1.5 w-1.5 rounded-full bg-emerald-500" />
            有更新
          </span>
        </button>

        <!-- Dual-Mode Workbench Switcher (Scheme A) -->
        <div class="ml-1 inline-flex h-8 items-center rounded-lg border border-border bg-muted/70 p-0.5">
          <button
            type="button"
            class="inline-flex h-full items-center gap-1.5 rounded-md px-2.5 text-[11px] font-medium leading-none transition-colors cursor-pointer"
            :class="
              workMode === 'release'
                ? 'bg-primary text-primary-foreground shadow-2xs'
                : 'text-muted-foreground hover:text-foreground'
            "
            @click="$emit('update:workMode', 'release')"
          >
            <Rocket class="h-3 w-3 shrink-0" />
            <span class="leading-none">构建发布</span>
          </button>
          <button
            type="button"
            class="inline-flex h-full items-center gap-1.5 rounded-md px-2.5 text-[11px] font-medium leading-none transition-colors cursor-pointer"
            :class="
              workMode === 'dev'
                ? 'bg-primary text-primary-foreground shadow-2xs'
                : 'text-muted-foreground hover:text-foreground'
            "
            @click="$emit('update:workMode', 'dev')"
          >
            <Play class="h-2.5 w-2.5 shrink-0 fill-current" />
            <span class="leading-none">本地开发</span>
            <span
              v-if="runningDevCount > 0"
              class="inline-flex h-4 items-center gap-1 rounded-full px-1.5 font-mono text-[10px] leading-none"
              :class="
                workMode === 'dev'
                  ? 'bg-primary-foreground/20 text-primary-foreground'
                  : 'bg-emerald-500/15 text-emerald-700'
              "
            >
              <span
                class="h-1.5 w-1.5 shrink-0 rounded-full animate-pulse"
                :class="workMode === 'dev' ? 'bg-emerald-300' : 'bg-emerald-500'"
              />
              <span class="leading-none">{{ runningDevCount }}</span>
            </span>
          </button>
        </div>
      </div>
    </div>

    <!-- Right: Quick Palette + Tools -->
    <div class="flex shrink-0 items-center gap-2">
      <button
        type="button"
        class="flex h-8 items-center gap-2 rounded-md border border-border bg-muted/60 px-2.5 text-xs text-muted-foreground hover:bg-secondary hover:text-foreground cursor-pointer"
        @click="$emit('open-quick-search')"
      >
        <Search class="h-3.5 w-3.5" />
        <span>快速切换</span>
        <kbd class="rounded border border-border bg-card px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
          Ctrl+K
        </kbd>
      </button>

      <Button
        variant="outline"
        size="default"
        :title="`通知配置（系统提醒：${systemNotificationsEnabled ? '开' : '关'}；企微机器人：${wecomEnabled ? '已启用' : '未启用'}）`"
        @click="$emit('open-notification-settings')"
      >
        <span class="relative inline-flex items-center">
          <Bell class="h-3.5 w-3.5" :class="systemNotificationsEnabled || wecomEnabled ? 'text-primary' : 'text-muted-foreground'" />
          <span
            v-if="wecomEnabled"
            class="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full bg-emerald-500 ring-1 ring-card"
          />
        </span>
        <span>通知配置</span>
      </Button>

      <Button variant="outline" size="default" @click="$emit('open-servers')">
        <Server class="h-3.5 w-3.5" />
        <span>服务器管理</span>
      </Button>

      <Button variant="outline" size="default" @click="$emit('open-storage')">
        <HardDrive class="h-3.5 w-3.5" />
        <span>存储清理</span>
      </Button>

      <Button variant="outline" size="default" @click="$emit('open-import-export')">
        <ArrowLeftRight class="h-3.5 w-3.5" />
        <span>导入/导出</span>
      </Button>

      <Button variant="default" size="default" @click="$emit('open-add-project')">
        <FolderPlus class="h-3.5 w-3.5" />
        <span>添加项目</span>
      </Button>
    </div>
  </header>
</template>

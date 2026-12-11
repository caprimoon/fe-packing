<script setup lang="ts">
import { DialogContent, DialogOverlay, DialogPortal, DialogRoot, DialogTitle } from 'reka-ui'
import { X } from 'lucide-vue-next'
import { cn } from '@/lib/utils'

const open = defineModel<boolean>('open', { required: true })

defineProps<{
  title: string
  description?: string
  maxWidthClass?: string
}>()
</script>

<template>
  <DialogRoot v-model:open="open">
    <DialogPortal>
      <DialogOverlay
        class="fixed inset-0 z-50 bg-slate-950/40 backdrop-blur-[1px] data-[state=open]:animate-in data-[state=closed]:animate-out"
      />
      <DialogContent
        :class="
          cn(
            'fixed left-1/2 top-1/2 z-50 flex max-h-[88vh] w-[94vw] -translate-x-1/2 -translate-y-1/2 flex-col rounded-lg border border-border bg-card shadow-xl focus:outline-none',
            maxWidthClass ?? 'max-w-2xl',
          )
        "
      >
        <div class="flex items-start justify-between border-b border-border px-5 py-3.5">
          <div>
            <DialogTitle class="text-sm font-semibold text-foreground">{{ title }}</DialogTitle>
            <p v-if="description" class="mt-0.5 text-xs text-muted-foreground">
              {{ description }}
            </p>
          </div>
          <button
            type="button"
            class="rounded p-1 text-muted-foreground hover:bg-secondary hover:text-foreground cursor-pointer"
            @click="open = false"
          >
            <X class="h-4 w-4" />
          </button>
        </div>

        <div class="flex-1 overflow-y-auto px-5 py-4">
          <slot />
        </div>

        <div v-if="$slots.footer" class="flex items-center justify-end gap-2 border-t border-border bg-muted/40 px-5 py-3">
          <slot name="footer" />
        </div>
      </DialogContent>
    </DialogPortal>
  </DialogRoot>
</template>

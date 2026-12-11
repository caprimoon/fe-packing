<script setup lang="ts">
import { Check } from 'lucide-vue-next'
import { cn } from '@/lib/utils'

const checked = defineModel<boolean>({ default: false })

defineProps<{
  disabled?: boolean
  class?: string
}>()
</script>

<template>
  <button
    type="button"
    role="checkbox"
    :aria-checked="checked"
    :disabled="disabled"
    :class="
      cn(
        'inline-flex h-4 w-4 shrink-0 items-center justify-center rounded border transition-colors cursor-pointer disabled:cursor-not-allowed disabled:opacity-50',
        checked
          ? 'border-primary bg-primary text-primary-foreground'
          : 'border-input bg-card hover:border-primary/60',
        $props.class,
      )
    "
    @click="checked = !checked"
  >
    <Check v-if="checked" class="h-3 w-3 stroke-[2.75]" />
  </button>
</template>

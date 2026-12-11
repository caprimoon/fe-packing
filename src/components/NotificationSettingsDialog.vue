<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import {
  AlertCircle,
  Bell,
  CheckCircle2,
  Loader2,
  MessageSquare,
  Radio,
  Send,
  ShieldCheck,
  X,
} from 'lucide-vue-next'
import Dialog from '@/components/ui/Dialog.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Checkbox from '@/components/ui/Checkbox.vue'
import Badge from '@/components/ui/Badge.vue'
import { api } from '@/lib/api'
import type { AppSettings, SaveAppSettingsInput, WecomTestResult } from '@/types/ipc'

const open = defineModel<boolean>('open', { required: true })

const props = defineProps<{
  settings: AppSettings | null
}>()

const emit = defineEmits<{
  (e: 'saved', settings: AppSettings): void
}>()

const systemNotificationsEnabled = ref(true)
const wecomEnabled = ref(false)
const wecomMode = ref<'aibot_ws' | 'webhook'>('aibot_ws')
const wecomWsUrl = ref('wss://openws.work.weixin.qq.com')
const wecomBotId = ref('')
const wecomSecret = ref('')
const keepExistingSecret = ref(true)
const hasSavedSecret = ref(false)
const wecomChatType = ref<1 | 2>(1)
const wecomChatId = ref('')
const wecomWebhookUrl = ref('')
const keepExistingWebhook = ref(true)
const hasSavedWebhook = ref(false)
const webhookPreview = ref<string | null>(null)
const wecomNotifyOnDeploy = ref(true)
const wecomNotifyOnRollback = ref(true)

const saving = ref(false)
const testing = ref(false)
const capturing = ref(false)
const errorMessage = ref<string | null>(null)
const testResult = ref<WecomTestResult | null>(null)
const captureBanner = ref<string | null>(null)
const userManuallyToggledWecom = ref(false)

function syncFormFromProps(s: AppSettings | null) {
  systemNotificationsEnabled.value = s?.system_notifications_enabled ?? true
  wecomEnabled.value = s?.wecom_enabled ?? false
  wecomMode.value = s?.wecom_mode === 'webhook' ? 'webhook' : 'aibot_ws'
  wecomWsUrl.value = s?.wecom_ws_url || 'wss://openws.work.weixin.qq.com'
  wecomBotId.value = s?.wecom_bot_id ?? ''
  wecomSecret.value = ''
  hasSavedSecret.value = s?.wecom_has_secret ?? false
  keepExistingSecret.value = true
  wecomChatType.value = s?.wecom_chat_type === 2 ? 2 : 1
  wecomChatId.value = s?.wecom_chat_id ?? ''
  wecomWebhookUrl.value = ''
  hasSavedWebhook.value = s?.wecom_has_webhook_url ?? false
  keepExistingWebhook.value = true
  webhookPreview.value = s?.wecom_webhook_preview ?? null
  wecomNotifyOnDeploy.value = s?.wecom_notify_on_deploy ?? true
  wecomNotifyOnRollback.value = s?.wecom_notify_on_rollback ?? true
}

watch(open, (val) => {
  if (val) {
    syncFormFromProps(props.settings)
    errorMessage.value = null
    testResult.value = null
    captureBanner.value = null
    capturing.value = false
    userManuallyToggledWecom.value = false
  } else if (capturing.value) {
    capturing.value = false
    void api.cancelWecomChatCapture()
  }
})

watch([wecomWebhookUrl, wecomBotId, wecomSecret, wecomChatId], ([webhook, botId, secret, chatId]) => {
  if (userManuallyToggledWecom.value || wecomEnabled.value) return
  const hasNewInput =
    wecomMode.value === 'webhook'
      ? webhook.trim().length > 0
      : botId.trim().length > 0 || secret.trim().length > 0 || chatId.trim().length > 0
  if (hasNewInput) {
    wecomEnabled.value = true
  }
})

const hasAnyWecomCredentials = computed(
  () =>
    hasSavedWebhook.value ||
    hasSavedSecret.value ||
    wecomWebhookUrl.value.trim().length > 0 ||
    wecomBotId.value.trim().length > 0,
)

const canSave = computed(() => !saving.value && !testing.value)

function buildInput(): SaveAppSettingsInput {
  return {
    system_notifications_enabled: systemNotificationsEnabled.value,
    wecom_enabled: wecomEnabled.value,
    wecom_mode: wecomMode.value,
    wecom_ws_url: wecomWsUrl.value.trim() || 'wss://openws.work.weixin.qq.com',
    wecom_bot_id: wecomBotId.value.trim(),
    wecom_secret: wecomSecret.value.trim() || null,
    keep_existing_wecom_secret: keepExistingSecret.value,
    wecom_chat_type: wecomChatType.value,
    wecom_chat_id: wecomChatId.value.trim(),
    wecom_webhook_url: wecomWebhookUrl.value.trim() || null,
    keep_existing_wecom_webhook: keepExistingWebhook.value,
    wecom_notify_on_deploy: wecomNotifyOnDeploy.value,
    wecom_notify_on_rollback: wecomNotifyOnRollback.value,
    github_repo: props.settings?.github_repo ?? null,
    github_proxy_url: props.settings?.github_proxy_url ?? null,
    auto_check_updates: props.settings?.auto_check_updates ?? null,
    artifact_retention_count: props.settings?.artifact_retention_count ?? null,
    task_log_retention_count: props.settings?.task_log_retention_count ?? null,
  }
}

async function handleSave() {
  errorMessage.value = null
  testResult.value = null
  if (wecomEnabled.value) {
    if (wecomMode.value === 'aibot_ws') {
      if (!wecomBotId.value.trim()) {
        errorMessage.value = '启用企微智能机器人通知时，请填写 Bot ID'
        return
      }
      if (!wecomSecret.value.trim() && !(hasSavedSecret.value && keepExistingSecret.value)) {
        errorMessage.value = '启用企微智能机器人通知时，请填写 Secret'
        return
      }
      if (!wecomChatId.value.trim()) {
        errorMessage.value =
          '请填写目标会话 ID（可填企微 userid，或点击「监听捕获 ID」后向机器人发消息自动获取）'
        return
      }
    } else if (
      !wecomWebhookUrl.value.trim() &&
      !(hasSavedWebhook.value && keepExistingWebhook.value)
    ) {
      errorMessage.value = '启用企微群机器人通知时，请填写 Webhook 地址'
      return
    }
  }

  saving.value = true
  try {
    const updated = await api.saveAppSettings(buildInput())
    emit('saved', updated)
    open.value = false
  } catch (err) {
    errorMessage.value = String(err)
  } finally {
    saving.value = false
  }
}

async function handleTestSend() {
  errorMessage.value = null
  testResult.value = null
  testing.value = true
  try {
    const res = await api.testWecomNotification(buildInput())
    testResult.value = res
    if (res.ok && !wecomEnabled.value && !userManuallyToggledWecom.value) {
      wecomEnabled.value = true
    }
  } catch (err) {
    testResult.value = { ok: false, message: String(err) }
  } finally {
    testing.value = false
  }
}

async function handleStartCapture() {
  errorMessage.value = null
  testResult.value = null
  captureBanner.value = null
  if (!wecomBotId.value.trim()) {
    errorMessage.value = '请先填写 Bot ID 再监听会话 ID'
    return
  }
  if (!wecomSecret.value.trim() && !(hasSavedSecret.value && keepExistingSecret.value)) {
    errorMessage.value = '请先填写 Secret 再监听会话 ID'
    return
  }

  capturing.value = true
  try {
    const res = await api.captureWecomChatId(buildInput())
    wecomChatId.value = res.chat_id
    wecomChatType.value = res.chat_type === 2 ? 2 : 1
    if (!wecomEnabled.value && !userManuallyToggledWecom.value) {
      wecomEnabled.value = true
    }
    captureBanner.value = `${res.event_summary}：${res.chat_id}（${
      res.chat_type === 2 ? '群聊' : '单聊'
    }），已自动填入上方输入框`
  } catch (err) {
    errorMessage.value = String(err)
  } finally {
    capturing.value = false
  }
}

async function handleCancelCapture() {
  capturing.value = false
  await api.cancelWecomChatCapture()
}
</script>

<template>
  <Dialog
    v-model:open="open"
    title="通知与提醒配置"
    description="配置 Windows 系统级任务通知与企业微信机器人部署推送（密钥经 Windows DPAPI 加密存库）"
    max-width-class="max-w-xl"
  >
    <div class="space-y-4 text-xs">
      <!-- Windows System Notification Card -->
      <div class="rounded-lg border border-border bg-muted/20 p-3.5">
        <div class="flex items-center justify-between gap-3">
          <div class="flex items-start gap-2.5">
            <Bell class="mt-0.5 h-4 w-4 shrink-0 text-primary" />
            <div>
              <div class="font-semibold text-foreground">Windows 系统级桌面提醒</div>
              <p class="mt-0.5 text-[11px] text-muted-foreground">
                构建完成、部署成功或回滚完成后，向 Windows 通知中心发送桌面 Toast 提醒
              </p>
            </div>
          </div>
          <label class="flex shrink-0 items-center gap-2 cursor-pointer select-none">
            <Checkbox v-model="systemNotificationsEnabled" />
            <span class="font-medium text-foreground">
              {{ systemNotificationsEnabled ? '已开启' : '已关闭' }}
            </span>
          </label>
        </div>
      </div>

      <!-- Enterprise WeChat Notification Card -->
      <div class="rounded-lg border border-border bg-card p-3.5 space-y-3.5">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-2">
            <MessageSquare class="h-4 w-4 text-emerald-600" />
            <span class="font-semibold text-foreground">企业微信机器人通知</span>
            <Badge v-if="wecomEnabled" variant="success" class="text-[10px]">已启用</Badge>
          </div>
          <label
            class="flex items-center gap-2 rounded-md border px-2.5 py-1 cursor-pointer select-none transition-colors"
            :class="
              wecomEnabled
                ? 'border-emerald-300 bg-emerald-50 text-emerald-800'
                : 'border-amber-300 bg-amber-50 text-amber-800'
            "
          >
            <Checkbox
              v-model="wecomEnabled"
              @update:model-value="userManuallyToggledWecom = true"
            />
            <span class="font-medium">
              {{ wecomEnabled ? '已启用企微通知' : '未启用企微通知（点此开启）' }}
            </span>
          </label>
        </div>

        <div
          v-if="!wecomEnabled && hasAnyWecomCredentials"
          class="flex items-start gap-2 rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-[11px] text-amber-800"
        >
          <AlertCircle class="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600" />
          <span>
            当前尚未勾选「启用企微通知」，部署/回滚完成后不会自动推送；如需自动通知请开启上方开关并点击保存。
          </span>
        </div>

        <div class="flex flex-wrap items-center gap-4 rounded-md bg-muted/40 px-3 py-2 text-[11px]">
          <span class="text-muted-foreground">触发时机：</span>
          <label class="flex items-center gap-1.5 cursor-pointer select-none">
            <Checkbox v-model="wecomNotifyOnDeploy" />
            <span>部署成功后通知</span>
          </label>
          <label class="flex items-center gap-1.5 cursor-pointer select-none">
            <Checkbox v-model="wecomNotifyOnRollback" />
            <span>回滚成功后通知</span>
          </label>
        </div>

        <!-- Mode Selector -->
        <div class="grid grid-cols-2 gap-1 rounded-md border border-border bg-muted/50 p-1">
          <button
            type="button"
            class="rounded px-2.5 py-1.5 text-xs font-medium transition-colors cursor-pointer"
            :class="
              wecomMode === 'aibot_ws'
                ? 'bg-card text-foreground shadow-2xs'
                : 'text-muted-foreground hover:text-foreground'
            "
            @click="wecomMode = 'aibot_ws'"
          >
            智能机器人（长连接 API）
          </button>
          <button
            type="button"
            class="rounded px-2.5 py-1.5 text-xs font-medium transition-colors cursor-pointer"
            :class="
              wecomMode === 'webhook'
                ? 'bg-card text-foreground shadow-2xs'
                : 'text-muted-foreground hover:text-foreground'
            "
            @click="wecomMode = 'webhook'"
          >
            群机器人 Webhook
          </button>
        </div>

        <!-- Mode 1: AI Bot Long Connection -->
        <div v-if="wecomMode === 'aibot_ws'" class="space-y-3">
          <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label class="mb-1 block font-medium text-foreground">Bot ID *</label>
              <Input
                v-model="wecomBotId"
                placeholder="例如 aib_xxxxxxxxxxxxxxxx"
                class="font-mono"
              />
            </div>

            <div>
              <div class="mb-1 flex items-center justify-between gap-2">
                <label class="font-medium text-foreground">Secret *</label>
                <span
                  v-if="hasSavedSecret && keepExistingSecret && !wecomSecret"
                  class="inline-flex items-center gap-1 text-[10px] text-emerald-700"
                >
                  <ShieldCheck class="h-3 w-3" />
                  已保存加密密钥
                </span>
              </div>
              <Input
                v-model="wecomSecret"
                type="password"
                :placeholder="
                  hasSavedSecret ? '已保存（留空沿用原有密钥）' : '粘贴企微长连接 Secret'
                "
                class="font-mono"
              />
            </div>
          </div>

          <div class="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <div>
              <label class="mb-1 block font-medium text-foreground">会话类型</label>
              <select
                v-model.number="wecomChatType"
                class="flex h-8 w-full rounded-md border border-input bg-card px-2.5 text-xs text-foreground shadow-2xs focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                <option :value="1">单聊（个人）</option>
                <option :value="2">群聊</option>
              </select>
            </div>

            <div class="sm:col-span-2">
              <div class="mb-1 flex items-center justify-between gap-2">
                <label class="font-medium text-foreground">
                  目标会话 ID *
                  <span class="font-normal text-muted-foreground">
                    （{{ wecomChatType === 1 ? '企微 userid' : '群 chatid' }}）
                  </span>
                </label>
                <Button
                  v-if="!capturing"
                  variant="outline"
                  size="sm"
                  class="h-6 px-2 text-[11px]"
                  @click="handleStartCapture"
                >
                  <Radio class="h-3 w-3 text-primary" />
                  <span>监听捕获 ID</span>
                </Button>
                <Button
                  v-else
                  variant="outline"
                  size="sm"
                  class="h-6 px-2 text-[11px] border-amber-300 text-amber-700 hover:bg-amber-50"
                  @click="handleCancelCapture"
                >
                  <X class="h-3 w-3" />
                  <span>取消监听</span>
                </Button>
              </div>
              <Input
                v-model="wecomChatId"
                :placeholder="
                  wecomChatType === 1
                    ? '填写成员 userid，或点击「监听捕获 ID」自动获取'
                    : '填写群聊 chatid，或拉机器人进群 @ 后捕获'
                "
                class="font-mono"
              />
            </div>
          </div>

          <!-- Listening Hint -->
          <div
            v-if="capturing"
            class="flex items-start gap-2 rounded-md border border-blue-200 bg-blue-50 px-3 py-2 text-[11px] text-blue-800"
          >
            <Loader2 class="mt-0.5 h-3.5 w-3.5 shrink-0 animate-spin text-primary" />
            <div>
              <div class="font-medium">正在通过长连接监听企微消息回调（60 秒超时）...</div>
              <div class="mt-0.5 text-blue-700">
                请现在在企业微信客户端中打开该智能机器人窗口（或发送一条消息如 <code class="font-mono">hi</code>，群聊请 <code class="font-mono">@机器人</code>），收到回调后将自动回填会话 ID。
              </div>
            </div>
          </div>

          <!-- Capture Success Banner -->
          <div
            v-if="captureBanner"
            class="flex items-start gap-2 rounded-md border border-emerald-200 bg-emerald-50 px-3 py-2 text-[11px] text-emerald-800"
          >
            <CheckCircle2 class="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-600" />
            <span>{{ captureBanner }}</span>
          </div>

          <div>
            <label class="mb-1 block text-[11px] text-muted-foreground">
              长连接网关地址（默认公有云地址，私有化部署可改）
            </label>
            <Input
              v-model="wecomWsUrl"
              placeholder="wss://openws.work.weixin.qq.com"
              class="font-mono text-[11px]"
            />
          </div>

          <p class="text-[11px] text-muted-foreground leading-relaxed">
            提示：企微智能机器人要求同一机器人同一时间仅保持一个活跃长连接，且单聊目标成员需曾与该机器人有过会话或处于可见范围内。若不确定自己的 <code class="font-mono">userid</code>，点击上方「监听捕获 ID」后向机器人发一条消息即可自动取得。
          </p>
        </div>

        <!-- Mode 2: Group Webhook -->
        <div v-else class="space-y-2.5">
          <div>
            <div class="mb-1 flex items-center justify-between gap-2">
              <label class="font-medium text-foreground">企微群机器人 Webhook 地址 *</label>
              <span
                v-if="hasSavedWebhook && keepExistingWebhook && !wecomWebhookUrl"
                class="inline-flex items-center gap-1 text-[10px] text-emerald-700"
              >
                <ShieldCheck class="h-3 w-3" />
                已保存
              </span>
            </div>
            <Input
              v-model="wecomWebhookUrl"
              type="password"
              :placeholder="
                webhookPreview
                  ? `已保存 (${webhookPreview})，留空沿用`
                  : 'https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...'
              "
              class="font-mono"
            />
          </div>
          <p class="text-[11px] text-muted-foreground">
            在企业微信群「群机器人 → 添加自定义机器人」中复制 Webhook 地址粘贴即可，发送时不占长连接名额。
          </p>
        </div>
      </div>

      <!-- Error / Test Result Banners -->
      <div
        v-if="errorMessage"
        class="flex items-start gap-2 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-700"
      >
        <AlertCircle class="mt-0.5 h-4 w-4 shrink-0" />
        <span class="break-all">{{ errorMessage }}</span>
      </div>

      <div
        v-if="testResult"
        class="flex items-start gap-2 rounded-md border px-3 py-2 text-xs"
        :class="
          testResult.ok
            ? 'border-emerald-200 bg-emerald-50 text-emerald-800'
            : 'border-red-200 bg-red-50 text-red-700'
        "
      >
        <CheckCircle2 v-if="testResult.ok" class="mt-0.5 h-4 w-4 shrink-0 text-emerald-600" />
        <AlertCircle v-else class="mt-0.5 h-4 w-4 shrink-0 text-red-600" />
        <span class="break-all">{{ testResult.message }}</span>
      </div>
    </div>

    <template #footer>
      <div class="flex w-full items-center justify-between gap-2">
        <Button variant="outline" :disabled="testing || capturing" @click="handleTestSend">
          <Loader2 v-if="testing" class="h-3.5 w-3.5 animate-spin" />
          <Send v-else class="h-3.5 w-3.5" />
          <span>{{ testing ? '测试发送中...' : '发送测试消息' }}</span>
        </Button>

        <div class="flex items-center gap-2">
          <Button variant="outline" @click="open = false">取消</Button>
          <Button variant="default" :disabled="!canSave" @click="handleSave">
            <Loader2 v-if="saving" class="h-3.5 w-3.5 animate-spin" />
            <span>{{ saving ? '保存中...' : '保存配置' }}</span>
          </Button>
        </div>
      </div>
    </template>
  </Dialog>
</template>

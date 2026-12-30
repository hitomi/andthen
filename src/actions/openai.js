// replaces: 63c7348d85985b79561a9ea76b15cdf047c25805bb51c4c006b23708a9850e1f 2e713edb8c3491290ed661a5854af59271563d51c35f82b718926ea168e783ac
// OpenAI-compatible chat completions, including Ollama's local /v1 endpoint.
import { events } from "andthen/net"

export const meta = {
  name: { en: "OpenAI Compatible", "zh-CN": "OpenAI 兼容服务" },
  icon: "sparkles",
  accepts: ["text", "image"],
  settings: {
    endpoint: {
      type: "text",
      label: { en: "Base URL", "zh-CN": "接口地址" },
      hint: { en: "Include /v1", "zh-CN": "包含 /v1" },
      default: "http://127.0.0.1:11434/v1"
    },
    key: {
      type: "secret",
      label: { en: "API key", "zh-CN": "API 密钥" },
      hint: { en: "Optional", "zh-CN": "可选" }
    },
    model: {
      type: "text",
      label: { en: "Model", "zh-CN": "模型" },
      hint: { en: "Leave blank to use the first available model", "zh-CN": "留空时使用第一个可用模型" },
      suggestions: "listModels"
    }
  },
  params: {
    language: {
      type: "text",
      label: { en: "Target language", "zh-CN": "目标语言" },
      default: "Simplified Chinese"
    },
    prompt: {
      type: "template",
      withImage: true,
      label: { en: "Prompt", "zh-CN": "提示词" },
      hint: {
        en: "{{ text or image }} uses the original input. {{ ocr }} reads text locally. {{ input }} asks a question. {{ param.language }} sets the target language",
        "zh-CN": "{{ text or image }} 使用原文或原图，{{ ocr }} 在本地识别文字，{{ input }} 允许补充提问，{{ param.language }} 为目标语言"
      },
      default: "{{ text or image }}\n{{ input }}"
    }
  },
  inputs: {
    input: {
      type: "text",
      whenReferenced: true,
      label: { en: "Question", "zh-CN": "问题" },
      placeholder: { en: "Ask a question and press Enter", "zh-CN": "输入问题并按回车发送" }
    }
  },
  output: { format: "markdown", preserveBreaks: true }
}

export const presets = [
  {
    name: { en: "Translate", "zh-CN": "翻译" },
    params: { prompt: "Translate into {{ param.language }}. Preserve formatting and code. Return only the translation.\n{{ text or image }}" }
  },
  {
    name: { en: "Key points", "zh-CN": "提炼要点" },
    params: { prompt: "Summarize in up to three bullets. Keep key numbers.\n{{ text or image }}" }
  },
  {
    name: { en: "Explain an error", "zh-CN": "解释报错" },
    params: { prompt: "Explain the error and suggest the first troubleshooting step.\n{{ text or image }}" }
  },
  {
    name: { en: "Ask AI", "zh-CN": "自由提问" },
    params: { prompt: meta.params.prompt.default }
  },
  {
    name: { en: "Clean up OCR text", "zh-CN": "整理截图文字" },
    params: { prompt: "Clean up this transcript. Preserve its structure.\n{{ text or ocr }}" }
  }
]

async function request({ endpoint, key }, path, body) {
  const base = endpoint.trim().replace(/\/+$/, "")
  if (!base) throw new Error("Missing API endpoint")
  const headers = { "Content-Type": "application/json" }
  if (key) headers.Authorization = "Bearer " + key
  const response = await fetch(base + path, body
    ? { headers, method: "POST", body: JSON.stringify(body) }
    : { headers })
  if (!response.ok) {
    const detail = await response.text()
    throw new Error(`HTTP ${response.status} ${detail.slice(0, 512)}`)
  }
  return response
}

export async function listModels({ settings }) {
  const response = await request(settings, "/models")
  return (await response.json()).data.map(item => item.id)
}

export default async function ({ input, settings, params }) {
  const { text } = params.prompt
  const image = params.prompt.image && input.image
  if (!text.trim() && !image) throw new Error("Empty prompt")
  const content = image ? [
    { type: "text", text: text.trim() },
    { type: "image_url", image_url: { url: `data:${image.mime};base64,${image.data}` } }
  ] : text
  const model = settings.model?.trim() || (await listModels({ settings }))[0]
  if (!model) throw new Error("No models available")
  const body = { model, messages: [{ role: "user", content }], stream: true }
  // Keep local quick actions responsive on Ollama thinking models.
  if (new URL(settings.endpoint).port === "11434") body.reasoning_effort = "none"
  const response = await request(settings, "/chat/completions", body)
  if (!response.headers.get("content-type")?.includes("text/event-stream")) {
    const result = await response.json()
    if (result.error) throw new Error(result.error.message)
    return result.choices[0].message.content
  }

  let received = false
  let finished = false
  for await (const { data } of events(response)) {
    if (data.trim() === "[DONE]") {
      finished = true
      break
    }
    const part = JSON.parse(data)
    if (part.error) throw new Error(part.error.message ?? part.error)
    const choice = part.choices?.[0]
    if (choice?.finish_reason) finished = true
    const text = choice?.delta?.content
    if (text) {
      emit(text)
      received = true
    }
  }
  if (!received) throw new Error("No text in model response")
  if (!finished) throw new Error("Model response ended early. The text may be incomplete")
}

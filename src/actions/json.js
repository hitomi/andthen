export const meta = {
  name: "JSON",
  output: { format: "json" },
  params: {
    pretty: { type: "switch", label: { en: "Indent output", "zh-CN": "缩进输出" }, default: true }
  }
}

export const presets = [
  { name: { en: "Format JSON", "zh-CN": "整理 JSON" }, params: { pretty: true } },
  { name: { en: "Compact JSON", "zh-CN": "压缩 JSON" }, params: { pretty: false } }
]

export default function ({ input, params }) {
  return JSON.stringify(JSON.parse(input.text), null, params.pretty ? 2 : 0)
}

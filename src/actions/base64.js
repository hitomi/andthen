export const meta = {
  name: "Base64",
  params: {
    decode: { type: "switch", label: { en: "Decode", "zh-CN": "解码" }, default: false }
  }
}

export const presets = [
  { name: { en: "Encode Base64", "zh-CN": "Base64 编码" }, params: { decode: false } },
  { name: { en: "Decode Base64", "zh-CN": "Base64 解码" }, params: { decode: true } }
]

export default function ({ input, params }) {
  return params.decode
    ? Buffer.from(input.text.trim(), "base64").toString("utf8")
    : Buffer.from(input.text).toString("base64")
}

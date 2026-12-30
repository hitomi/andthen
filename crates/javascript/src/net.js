import { createParser } from "eventsource-parser/parse.js"

// Consume an existing response so POST, custom headers and cancellation all
// use fetch. Leaving the loop early also releases the response body.
export async function* events(response) {
  if (!response.ok || !response.body) {
    await response.body?.cancel()
    throw new Error("HTTP " + response.status)
  }
  const decoder = new TextDecoder()
  const pending = []
  const parser = createParser({
    maxBufferSize: 8 * 1024 * 1024,
    onError(error) {
      if (error.type === "max-buffer-size-exceeded") throw error
    },
    onEvent: event => pending.push(event)
  })
  for await (const chunk of response.body) {
    parser.feed(decoder.decode(chunk, { stream: true }))
    yield* pending
    pending.length = 0
  }
  parser.feed(decoder.decode())
  yield* pending
}

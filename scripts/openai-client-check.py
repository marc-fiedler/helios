#!/usr/bin/env python3
"""Drive Helios with the official `openai` client: models, a plain and a streamed completion,
and a client-side tool loop."""

import json
import sys

from openai import OpenAI

base_url, key, agent = sys.argv[1:4]
client = OpenAI(base_url=base_url, api_key=key, default_headers={"x-helios-project": "helios-smoke"})

assert any(m.id for m in client.models.list().data)
completion = client.chat.completions.create(model=agent, messages=[{"role": "user", "content": "python client"}])
assert completion.choices[0].message.content
assert completion.usage.total_tokens > 0

text = ""
finish = None
for chunk in client.chat.completions.create(
    model=agent,
    stream=True,
    stream_options={"include_usage": True},
    messages=[{"role": "user", "content": "python client streaming"}],
):
    if chunk.choices:
        text += chunk.choices[0].delta.content or ""
        finish = chunk.choices[0].finish_reason or finish
assert text and finish == "stop", (text, finish)
# A tool round-trip: the model asks, the client answers, Helios resumes the run.
tools = [{"type": "function", "function": {"name": "get_weather", "description": "Weather of a city",
          "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}}}]
messages = [{"role": "user", "content": "what is the weather in Zurich? (python tool loop)"}]
first = client.chat.completions.create(model=agent, messages=messages, tools=tools)
assert first.choices[0].finish_reason == "tool_calls", first
message = first.choices[0].message
messages.append(message.model_dump(exclude_none=True))
for call in message.tool_calls:
    assert call.function.name == "get_weather" and json.loads(call.function.arguments)["city"]
    messages.append({"role": "tool", "tool_call_id": call.id, "content": "sunny, 21 C"})
second = client.chat.completions.create(model=agent, messages=messages, tools=tools)
assert second.choices[0].finish_reason == "stop" and "sunny" in second.choices[0].message.content, second
print(json.dumps({"ok": True}))

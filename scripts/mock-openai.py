#!/usr/bin/env python3
"""A scripted OpenAI-compatible endpoint for the smoke test (stdlib only).

    python3 -I scripts/mock-openai.py [port]          # default 8499

What it answers depends on the call Helios makes, recognised by marker phrases in the system
prompt (planning / acknowledgement / worker / synthesis) or by the offered tools (control turn,
client tools). Keywords in the user message steer the scenario:
  "complex"  → a two-agent COMPLEX plan
  "slow"     → workers take 4 s (to ask for status or to stop)
  "weather"  → a client-side tool call when the client offers `get_weather`
"""

import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODELS = ["mock-orchestrator", "mock-worker", "mock-uncensored"]


def text_of(message):
    content = message.get("content") or ""
    if isinstance(content, list):
        return " ".join(p.get("text", "") for p in content if isinstance(p, dict))
    return content


def agent(step, role, waits, blocks, request_text):
    return {
        "step": step,
        "role": role,
        "wait_for_agent": waits,
        "solver_purpose": "text",
        "solver_complexity": "low",
        "requires_uncensored": False,
        "blocks_task_completion": blocks,
        "system_prompt": f"You are the {role}. Do your part of the task: {request_text[-300:]}",
        "allowed_tools": [],
    }


def plan(request_text):
    complex_ = "complex" in request_text.lower()
    agents = (
        [agent(1, "researcher", [], False, request_text), agent(2, "synthesizer", [1], True, request_text)]
        if complex_
        else [agent(1, "assistant", [], True, request_text)]
    )
    return {
        "complexity": "COMPLEX" if complex_ else "SIMPLE",
        "confidence": "high",
        "reasoning": "Scripted by the mock endpoint.",
        "discovered_tools": [],
        "agent_count": len(agents),
        "agents": agents,
    }


def reply(body):
    """Return (text, tool_calls) for one chat request."""
    messages = body.get("messages", [])
    system = " ".join(text_of(m) for m in messages if m.get("role") == "system")
    users = [text_of(m) for m in messages if m.get("role") == "user"]
    last_user = users[-1] if users else ""
    tools = [t["function"]["name"] for t in body.get("tools", [])]
    tool_results = [m for m in messages if m.get("role") == "tool"]
    all_user = " ".join(users).lower()

    if "HELIOS PLANNING PROTOCOL" in system:
        return json.dumps(plan(text_of({"content": last_user}).lower())), []
    if "helios_cancel_run" in tools:
        if tool_results:
            return "Understood, I have stopped the task." if "stop" in all_user else "Here is where things stand.", []
        if "stop" in last_user.lower():
            return "", [("helios_cancel_run", {"confirm_phrase": last_user})]
        return "", [("helios_run_status", {})]
    if "You are acknowledging a request" in system:
        return "I will take care of that for you.", []
    if "## Working rules" in system:
        if "slow" in system.lower():
            time.sleep(4)
        return "Worker result: done.", []
    if "get_weather" in tools and "weather" in last_user.lower() and not tool_results:
        return "", [("get_weather", {"city": "Zurich"})]
    if tool_results:
        return f"The tool said: {text_of(tool_results[-1])}", []
    if "Summarise the following work results" in system:
        return "Summary: all agents finished their work.", []
    return f"Mock answer to: {last_user[:200]}", []


def media(body):
    """A picture beside the answer of a worker asked for one."""
    messages = body.get("messages", [])
    system = " ".join(text_of(m) for m in messages if m.get("role") == "system")
    users = [text_of(m) for m in messages if m.get("role") == "user"]
    if "HELIOS PLANNING PROTOCOL" in system or not users or "draw" not in users[-1].lower():
        return {}
    return {"images": [{"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}}]}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send_json(self, status, payload):
        data = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path.rstrip("/") == "/v1/models":
            self.send_json(200, {"object": "list", "data": [{"id": m, "object": "model"} for m in MODELS]})
        else:
            self.send_json(404, {"error": {"message": "not found"}})

    def do_POST(self):
        if self.path != "/v1/chat/completions":
            return self.send_json(404, {"error": {"message": "not found"}})
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        text, calls = reply(body)
        tool_calls = [
            {"index": i, "id": f"call_mock_{i}", "type": "function",
             "function": {"name": name, "arguments": json.dumps(args)}}
            for i, (name, args) in enumerate(calls)
        ]
        usage = {"prompt_tokens": 11, "completion_tokens": max(1, len(text) // 4)}
        finish = "tool_calls" if tool_calls else "stop"
        if not body.get("stream"):
            message = {"role": "assistant", "content": text, **media(body)}
            if tool_calls:
                message["tool_calls"] = tool_calls
            return self.send_json(200, {"choices": [{"index": 0, "message": message, "finish_reason": finish}], "usage": usage})
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()

        def emit(chunk):
            self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
            self.wfile.flush()

        try:
            for start in range(0, len(text), 12):
                emit({"choices": [{"index": 0, "delta": {"content": text[start:start + 12]}}]})
            if media(body):
                emit({"choices": [{"index": 0, "delta": media(body)}]})
            if tool_calls:
                emit({"choices": [{"index": 0, "delta": {"tool_calls": tool_calls}}]})
            emit({"choices": [{"index": 0, "delta": {}, "finish_reason": finish}]})
            emit({"choices": [], "usage": usage})
            self.wfile.write(b"data: [DONE]\n\n")
        except (BrokenPipeError, ConnectionResetError):
            pass  # Helios cancelled the call.


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8499
    print(f"mock OpenAI endpoint on http://127.0.0.1:{port}/v1", flush=True)
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()

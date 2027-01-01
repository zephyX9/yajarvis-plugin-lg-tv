#!/usr/bin/env python3
"""Сквозная проверка бинарника на имитации телевизора (127.0.0.1:3000/3001). Запуск: python3 e2e/run.py <бинарник>"""
import asyncio, json, os, ssl, struct, subprocess, sys, tempfile, socket
import websockets

BIN = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else ""
MODE = {"state": "Active", "secure": True, "reject_signed": True, "pointer_ok": True}
LOG, VOL, KEYS = [], {"v": 10, "mute": False}, []
APPS = [{"id": "youtube.leanback.v4", "title": "YouTube"}, {"id": "netflix", "title": "Netflix"}]

async def tv(ws):
    if ws.request.path != "/":
        async for m in ws:
            KEYS.append(m.split("name:")[1].strip())
        return
    async for raw in ws:
        m = json.loads(raw)
        reply = lambda p, t="response": ws.send(json.dumps({"id": m.get("id"), "type": t, "payload": p}))
        if m["type"] == "hello":
            await reply({}, "hello")
        elif m["type"] == "register":
            p = m["payload"]
            if MODE["reject_signed"] and "signed" in p["manifest"]:
                await ws.send(json.dumps({"id": m["id"], "type": "error", "error": "401 bad signature"})); continue
            if p.get("client-key") != "KEY1":
                await reply({"pairingType": "PROMPT"}); await asyncio.sleep(0.3)
            await reply({"client-key": "KEY1"}, "registered")
        else:
            uri, p = m["uri"][7:], m.get("payload", {})
            LOG.append((uri, p))
            out = {"returnValue": True}
            if uri.endswith("getPowerState"): out["state"] = MODE["state"]
            elif uri.endswith("getinfo"): out["wiredInfo"] = {"macAddress": "aa:bb:cc:dd:ee:ff"}
            elif uri == "audio/getVolume": out["volumeStatus"] = {"volume": VOL["v"], "muteStatus": VOL["mute"]}
            elif uri == "audio/setVolume": VOL["v"] = p["volume"]
            elif uri == "audio/setMute": VOL["mute"] = p["mute"]
            elif uri.endswith("listLaunchPoints"): out["launchPoints"] = APPS
            elif uri.endswith("getForegroundAppInfo"): out["appId"] = "netflix"
            elif uri.endswith("getPointerInputSocket"): out["socketPath"] = "wss://10.9.9.9:3001/pointer/abc"
            elif uri == "tv/openChannel":
                await ws.send(json.dumps({"id": m["id"], "type": "error", "error": "500 no tuner"})); continue
            await reply(out)

class Plugin:
    def __init__(self, cwd, settings):
        self.p = subprocess.Popen([BIN], cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, env={})
        self.settings = settings
        self.id = 0
    async def call(self, method, params):
        self.id += 1
        data = json.dumps({"id": self.id, "method": method, "params": params}).encode()
        def io():
            self.p.stdin.write(struct.pack("<I", len(data)) + data); self.p.stdin.flush()
            n = struct.unpack("<I", self.p.stdout.read(4))[0]
            reply = json.loads(self.p.stdout.read(n))
            assert reply["id"] == self.id, reply
            return reply
        return await asyncio.to_thread(io)

fails = []
def check(name, cond, got=None):
    print(("ok   " if cond else "FAIL ") + name + ("" if cond else f": {got}"))
    if not cond: fails.append(name)

async def main():
    d = tempfile.mkdtemp()
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=tv",
                    "-keyout", f"{d}/k.pem", "-out", f"{d}/c.pem"], check=True, capture_output=True)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); ctx.load_cert_chain(f"{d}/c.pem", f"{d}/k.pem")
    s1 = await websockets.serve(tv, "127.0.0.1", 3001, ssl=ctx)
    s2 = await websockets.serve(tv, "127.0.0.1", 3000)
    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); udp.bind(("127.0.0.1", 9)); udp.setblocking(False)
    data = f"{d}/data"; os.mkdir(data)
    pl = Plugin(data, {"ip": "127.0.0.1"})
    r = await pl.call("init", {"api": 2, "settings": pl.settings, "info": {}})
    check("init и инструмент", r["result"]["tools"][0]["name"] == "lg_tv", r)
    say = lambda t: pl.call("command", t)
    tool = lambda **a: pl.call("tool", {"name": "lg_tv", "arguments": a})
    voice = lambda t: pl.call("voice.command", {"source": "assistant", "text": t, "phrase": ""})
    r = await say("включи ютуб"); check("до сопряжения просит подключить", "Подключить" in r["result"], r)
    r = await say("включи свет"); check("чужая фраза", r["result"] is None, r)
    r = await pl.call("panel.action", {"action": "connect"}); check("сопряжение", r.get("result", {}).get("message") == "Телевизор подключён.", r)
    st = json.load(open(f"{data}/state.json"))
    check("ключ, отпечаток и MAC сохранены", st["key"] == "KEY1" and len(st["cert"]) == 64 and st["macs"] == ["aa:bb:cc:dd:ee:ff"], st)
    check("права файла 0600", os.stat(f"{data}/state.json").st_mode & 0o777 == 0o600)
    r = await voice("включи ютуб"); check("запуск YouTube", r["result"] == {"status": "handled", "answer": "Открываю YouTube."} and LOG[-1][1] == {"id": "youtube.leanback.v4"}, r)
    r = await say("сделай громче на телевизоре"); check("громче", VOL["v"] == 13 and r["result"] == "Громкость телевизора 13.", r)
    r = await say("выключи звук на телевизоре"); check("без звука", VOL["mute"] is True, r)
    r = await tool(action="status"); check("статус", r["result"] == "Телевизор включён, открыто: Netflix, звук выключен.", r)
    r = await say("пауза на телевизоре"); check("пауза через пульт (чужой адрес сокета игнорируется)", KEYS[-1:] == ["PAUSE"], (r, KEYS))
    KEYS.clear(); r = await say("перемотай на телевизоре назад на 30 секунд"); await asyncio.sleep(0.2)
    check("перемотка 3 нажатия", KEYS == ["LEFT"] * 3, (r, KEYS))
    r = await say("переключи на hdmi 1"); check("вход HDMI", LOG[-1] == ("tv/switchInput", {"inputId": "HDMI_1"}), LOG[-1])
    r = await tool(action="channel", value="5"); check("отказ телевизора виден", "не выполнил" in r.get("error", ""), r)
    r = await say("включи на телевизоре фильм"); check("незнакомое приложение — нейросети", r["result"] == {"passthrough": True}, r)
    r = await voice("телевизор расскажи сказку"); check("voice declined", r["result"] == {"status": "declined"}, r)
    r = await say("выключи телевизор"); check("выключение", LOG[-1][0] == "system/turnOff", LOG[-1])
    MODE["state"] = "Active Standby"
    n = len(LOG); r = await say("выключи телевизор")
    check("уже выключен: turnOff не шлём", "уже выключен" in r["result"] and not any(u == "system/turnOff" for u, _ in LOG[n:]), r)
    r = await say("что открыто на телевизоре"); check("статус выключенного", "выключен" in r["result"], r)
    async def wake_later():
        await asyncio.sleep(2.5); MODE["state"] = "Active"
    t = asyncio.create_task(wake_later())
    r = await say("включи телевизор"); check("включение: быстрый ответ", r["result"] == "Включаю телевизор.", r)
    await asyncio.sleep(3)
    try: pkt = udp.recv(200)
    except BlockingIOError: pkt = b""
    check("magic packet", pkt == b"\xff" * 6 + bytes.fromhex("aabbccddeeff") * 16, pkt[:12])
    await asyncio.sleep(1.5)
    r = await say("включи телевизор"); check("уже включён", r["result"] == "Телевизор уже включён.", r)
    # приглушение на время разговора
    async def event(kind, wait=0.6):
        await pl.call("event", {"type": kind}); await asyncio.sleep(wait)
    VOL.update(v=30, mute=False)
    await event("dialog.listening"); check("приглушил на 10", VOL["v"] == 20, VOL)
    await event("dialog.listening"); check("повтор не приглушает дважды", VOL["v"] == 20, VOL)
    await event("dialog.ended", 0.3); await event("dialog.listening", 1.5); check("новый разговор сразу — остаётся тихо", VOL["v"] == 20, VOL)
    r = await tool(action="status"); check("статус называет обычную громкость", "громкость 30" in r["result"], r)
    await event("dialog.ended", 1.8); check("вернул громкость", VOL["v"] == 30, VOL)
    await event("dialog.listening"); r = await say("сделай громче на телевизоре")
    check("громче во время разговора", r["result"] == "Громкость телевизора 33." and VOL["v"] == 20, (r, VOL))
    await event("dialog.ended", 1.8); check("вернул уже 33", VOL["v"] == 33, VOL)
    await event("dialog.listening"); VOL["v"] = 50; await event("dialog.ended", 1.8); check("пульт главнее", VOL["v"] == 50, VOL)
    await event("dialog.listening"); await say("выключи телевизор"); check("перед выключением вернул", VOL["v"] == 50, VOL)
    await event("dialog.ended", 1.8)
    VOL.update(v=5); await event("dialog.listening"); check("не ниже нуля", VOL["v"] == 0, VOL)
    await event("dialog.ended", 1.8); check("вернул 5", VOL["v"] == 5, VOL)
    MODE["state"] = "Active Standby"; n = len(LOG); await event("dialog.listening"); await event("dialog.ended", 1.5)
    check("выключенный не трогаем", not any("setVolume" in u for u, _ in LOG[n:]), LOG[n:])
    MODE["state"] = "Active"
    # телевизор пропал из сети
    s1.close(); s2.close(); await s1.wait_closed(); await s2.wait_closed()
    r = await say("что открыто на телевизоре"); check("нет связи", "выключен или не отвечает" in str(r["result"]), r)
    # подмена сертификата
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=evil",
                    "-keyout", f"{d}/k2.pem", "-out", f"{d}/c2.pem"], check=True, capture_output=True)
    evil = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); evil.load_cert_chain(f"{d}/c2.pem", f"{d}/k2.pem")
    s3 = await websockets.serve(tv, "127.0.0.1", 3001, ssl=evil)
    s4 = await websockets.serve(tv, "127.0.0.1", 3000)
    n = len(LOG); await asyncio.sleep(0.1)
    r = await say("выключи телевизор")
    check("чужой сертификат отклонён", "сертификат" in str(r["result"]).lower() and len(LOG) == n, (r, LOG[n:]))
    pl.p.kill()
    # старый телевизор: только ws, подписанный манифест принимается
    s3.close(); await s3.wait_closed()
    MODE.update(reject_signed=False)
    data2 = f"{d}/data2"; os.mkdir(data2)
    old = Plugin(data2, {})
    await old.call("init", {"api": 2, "settings": {"ip": "127.0.0.1"}, "info": {}})
    r = await old.call("panel.action", {"action": "connect"}); check("старая прошивка по ws", "подключён" in str(r), r)
    r = await old.call("command", "открой нетфликс"); check("запуск по ws", r["result"] == "Открываю Netflix.", r)
    old.p.kill(); s4.close()
    print("ПРОВАЛЕНО: %d" % len(fails) if fails else "ВСЕ ПРОВЕРКИ ПРОЙДЕНЫ")
    sys.exit(bool(fails))

if __name__ == "__main__":
    asyncio.run(main())

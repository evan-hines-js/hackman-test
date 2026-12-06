"""Read a Kimai team and deliver private Mattermost receipts for Month's End."""
import calendar
import hashlib
import json
import os
import re
import sqlite3
from datetime import date, datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen
from zoneinfo import ZoneInfo

KIMAI = "https://kimai.demo.faultdomain.io/api"
CHAT = "https://mattermost.demo.faultdomain.io"
DETROIT = ZoneInfo("America/Detroit")
DB = "/state/deliveries.sqlite"

def api(url, token, data=None):
    body = None if data is None else json.dumps(data).encode()
    request = Request(url, data=body, headers={"Authorization": "Bearer " + token,
                                               "Content-Type": "application/json"})
    with urlopen(request, timeout=30) as response:
        return json.load(response)

def roster():
    team = api(f"{KIMAI}/teams/{os.environ['KIMAI_TEAM']}", os.environ["KIMAI_TOKEN"])
    members = {m["user"]["id"]: m["user"] for m in team["members"]
               if m["user"]["enabled"] and m["user"]["username"] != "payroll.reader"}
    if not members:
        raise ValueError("Kimai team has no active payroll members")
    return members

def snapshot(period):
    first = date.fromisoformat(period + "-01")
    friday = first + timedelta(days=(4-first.weekday())%7)
    last = first.replace(day=calendar.monthrange(first.year,first.month)[1])
    start = friday-timedelta(days=4)
    people = roster()
    records = {i: {} for i in people}
    page = 1
    while True:
        query = urlencode(dict(user="all",active=0,begin=f"{start - timedelta(days=1)}T00:00:00",
                               end=f"{last + timedelta(days=1)}T23:59:59",page=page,size=200,orderBy="id",order="ASC"))
        try:
            rows=api(f"{KIMAI}/timesheets?{query}",os.environ["KIMAI_TOKEN"])
        except HTTPError as err:
            if page>1 and err.code==404:break
            raise
        for row in rows:
            if row["user"] not in people or not row["end"] or row["duration"]<=0:continue
            day=datetime.fromisoformat(row["begin"]).astimezone(DETROIT).date()
            if day.weekday()>4:continue
            week=day+timedelta(days=4-day.weekday())
            if week.month!=first.month or week.year!=first.year:continue
            ends=datetime.fromisoformat(row["end"]).astimezone(DETROIT).isoformat()
            key=week.isoformat()
            weeks=records[row["user"]]
            if key not in weeks or ends<weeks[key]:weeks[key]=ends
        if len(rows)<200:break
        page+=1
    return [{"member":u["alias"] or u["username"],"username":u["username"],"weeks":records[i]}
            for i,u in sorted(people.items(),key=lambda pair:pair[1]["username"])]

def matter(path, data=None):
    return api(CHAT+"/api/v4"+path,os.environ["MATTERMOST_TOKEN"],data)

def deliver(intent):
    purpose,period,username,body=(intent[k] for k in ("purpose","period_key","username","message"))
    if not re.fullmatch(r"\d{4}-\d{2}(/\d{4}-\d{2}-\d{2})?",period) or not 0<len(body)<=15000:
        raise ValueError("Invalid delivery")
    if purpose=="member":
        if username not in {u["username"] for u in roster().values()}:raise ValueError("Unknown payroll member")
    elif {"hr":"hr.operations","payroll":"payroll.accountant"}.get(purpose)!=username:
        raise ValueError("Unknown payroll destination")
    # Round zero keeps every historical receipt addressable.
    round_id=intent.get("demo_round",0)
    if type(round_id) is not int or round_id<0: raise ValueError("Invalid delivery round")
    identity=[purpose,period,username]
    if round_id: identity.append(round_id)
    key=hashlib.sha256(json.dumps(identity).encode()).hexdigest()
    db=sqlite3.connect(DB,timeout=60,isolation_level=None)
    try:
        db.execute("BEGIN IMMEDIATE")
        row=db.execute("SELECT post FROM receipts WHERE key=?",(key,)).fetchone()
        if row and row[0]:
            post=row[0];status="Already delivered"
        else:
            sender=matter("/users/me")["id"]
            recipient=matter("/users/username/"+username)["id"]
            channel=matter("/channels/direct",[sender,recipient])["id"]
            if not row:
                db.execute("INSERT INTO receipts VALUES(?,NULL)",(key,))
                db.commit()
                db.execute("BEGIN IMMEDIATE")
            # Recover an acknowledged or ambiguous delivery across a lost response or restart.
            page=0;post=None
            while True:
                history=matter(f"/channels/{channel}/posts?page={page}&per_page=100")
                post=next((p["id"] for p in history["posts"].values() if p["user_id"]==sender and p.get("props",{}).get("payroll_key")==key),None)
                if post or len(history["order"])<100:break
                page+=1
            status="Already delivered" if post else "Delivered"
            if not post:
                post=matter("/posts",dict(channel_id=channel,message=body,props={"payroll_key":key},pending_post_id=key))["id"]
            db.execute("UPDATE receipts SET post=? WHERE key=?",(post,key))
        db.commit()
        if status == "Already delivered":
            body = matter("/posts/"+post)["message"]
        return dict(message=body,delivery=status,post_url=f"{CHAT}/payroll/pl/{post}",post_id=post)
    finally:db.close()

class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        try:
            size=int(self.headers.get("Content-Length","0"))
            if not 0<size<=32768:raise ValueError("Invalid body")
            args=json.loads(self.rfile.read(size))
            if self.path=="/snapshot":result=snapshot(args["period"])
            elif self.path=="/deliver":result=deliver(args)
            else:self.send_error(404);return
            data=json.dumps(result).encode()
            self.send_response(200);self.send_header("Content-Type","application/json");self.send_header("Content-Length",str(len(data)));self.end_headers();self.wfile.write(data)
        except Exception as e:
            print(f"{self.path}: {type(e).__name__}: {e}",flush=True)
            self.send_error(502,"Payroll integration failed")
if __name__=="__main__":
    with sqlite3.connect(DB) as db:db.execute("CREATE TABLE IF NOT EXISTS receipts(key TEXT PRIMARY KEY, post TEXT)")
    ThreadingHTTPServer(("",8082),Handler).serve_forever()

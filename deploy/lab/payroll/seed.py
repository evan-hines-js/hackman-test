"""Seed the two dedicated demo installations via their APIs. Safe to rerun."""
import concurrent.futures
import json
import os
from pathlib import Path
import secrets
from datetime import date, timedelta

import requests

private = Path(os.environ.get("PAYROLL_KEY_DIR", "~/.config/pledge/lab/hackman/payroll")).expanduser()
kimai = os.environ.get("KIMAI_URL", "http://localhost:18401") + "/api"
chat = os.environ.get("MATTERMOST_URL", "http://localhost:18465") + "/api/v4"
def key(name):
    return (private / name).read_text().strip()
def save(name, value):
    with os.fdopen(os.open(private / name, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
        f.write(value)
def call(base, path, token=None, data=None, method=None):
    res = requests.request(method or ("POST" if data is not None else "GET"), base + path,
                           headers={"Authorization": "Bearer " + token} if token else {},
                           json=data, timeout=60)
    if not res.ok:
        raise RuntimeError(f"{path}: {res.status_code} {res.text[:500]}")
    return res.json() if res.content else {}
def parallel(fn, values):
    with concurrent.futures.ThreadPoolExecutor(max_workers=5) as pool:
        return list(pool.map(fn, values))
first = "Avery Morgan Sam Priya Mateo Evelyn Jordan Camille Theo Lin".split()
last = "Chen Rivera Brooks Patel Bennett Okafor Nguyen".split()
staff = [(a + " " + b, (a + "." + b).lower()) for b in last for a in first]
def seed_kimai():
    k = key("kimai-seed-token")
    def api(path, data=None): return call(kimai,path,k,data)
    users = {u["username"]:u for u in api("/users?visible=3")}
    def employee(person):
        name, login = person
        if login in users and not users[login]["enabled"]:
            return call(kimai,"/users/"+str(users[login]["id"]),k,{"enabled":True},method="PATCH")
        return users.get(login) or api("/users",dict(enabled=True,username=login,alias=name,email=login+"@example.invalid",plainPassword=secrets.token_urlsafe(32)))
    roster = parallel(employee, staff)
    if "payroll.reader" not in users:
        api("/users",dict(enabled=True,username="payroll.reader",email="kimai.reader@example.invalid",plainPassword=secrets.token_urlsafe(32),roles=["ROLE_TEAMLEAD"]))
    elif not users["payroll.reader"]["enabled"]:
        call(kimai,"/users/"+str(users["payroll.reader"]["id"]),k,{"enabled":True},method="PATCH")
    teams = api("/teams")
    team = next((v for v in teams if v["name"]=="Monthly payroll"),None)
    reader = next(u for u in api("/users") if u["username"]=="payroll.reader")
    if not team:
        team = api("/teams",dict(name="Monthly payroll",members=[dict(user=reader["id"],teamlead=True)]+[dict(user=u["id"],teamlead=False) for u in roster]))
    save("kimai-team",str(team["id"]))
    customers=api("/customers")
    customer=next((c for c in customers if c["name"]=="Juniper Works"),None) or api("/customers",dict(name="Juniper Works",country="US",currency="USD",timezone="America/Detroit"))
    projects=api("/projects")
    project=next((p for p in projects if p["name"]=="Client delivery"),None) or api("/projects",dict(name="Client delivery",customer=customer["id"]))
    activities=api("/activities")
    activity=next((a for a in activities if a["name"]=="Project work"),None) or api("/activities",dict(name="Project work",project=project["id"]))
    existing=set()
    page=1
    while True:
        rows=api(f"/timesheets?user=all&size=200&page={page}")
        existing.update(r["description"] for r in rows)
        if len(rows)<200:break
        page+=1
    entries=[]
    for idx,u in enumerate(roster):
        for month in [9,10,11,12]:
            friday=date(2026,month,1)
            friday += timedelta(days=(4-friday.weekday())%7)
            while friday.month==month:
                if not ((month,friday.day) in {(10,16),(12,25)} and idx%10==0):
                    for offset in range(5):
                        day=friday-timedelta(days=4-offset)
                        title=f"Client delivery · {day} · {u['username']}"
                        if title not in existing:
                            entries.append(dict(user=u["id"],project=project["id"],activity=activity["id"],begin=f"{day}T14:00:00",end=f"{day}T22:00:00",description=title))
                friday+=timedelta(days=7)
    print(f"Kimai team {team['id']}: {len(roster)} employees; writing {len(entries)} entries",flush=True)
    parallel(lambda e:api("/timesheets",e),entries)
    print("Kimai seed complete",flush=True)
def seed_chat():
    def login(name,password):
        r=requests.post(chat+"/users/login",json={"login_id":name,"password":password},timeout=15)
        r.raise_for_status()
        return r.headers["Token"]
    try: admin=login("demo.admin",key("mattermost-admin-password"))
    except requests.HTTPError:
        call(chat,"/users",data=dict(username="demo.admin",email="chat.admin@example.invalid",password=key("mattermost-admin-password")))
        admin=login("demo.admin",key("mattermost-admin-password"))
    def api(path,data=None):return call(chat,path,admin,data)
    team=next((t for t in api("/teams") if t["name"]=="payroll"),None) or api("/teams",dict(name="payroll",display_name="Juniper Works",type="I"))
    current={u["username"]:u for u in api("/users?per_page=200")}
    members={u["user_id"] for u in api(f"/teams/{team['id']}/members?per_page=200")}
    def employee(person):
        name,username=person
        actor=current.get(username)
        if not actor:
            given,family=name.split(" ",1)
            actor=api("/users",dict(username=username,first_name=given,last_name=family,email=username+"@example.invalid",password=key("mattermost-viewer-password") if username=="payroll.desk" else secrets.token_urlsafe(32)))
        if actor["id"] not in members:
            api(f"/teams/{team['id']}/members",dict(team_id=team["id"],user_id=actor["id"]))
        return actor
    extra=[("Payroll Desk","payroll.desk"),("HR Operations","hr.operations"),("Payroll Accountant","payroll.accountant")]
    parallel(employee,staff+extra)
    sender=api("/users/username/payroll.desk")
    if not (private/"mattermost-token").exists():
        tok=api("/users/"+sender["id"]+"/tokens",dict(description="Month's End notifications"))
        save("mattermost-token",tok["token"])
    print("Mattermost team ready; 70 employees plus the payroll desk, HR and accountant",flush=True)
if __name__=="__main__":
    import sys
    {"kimai":seed_kimai,"mattermost":seed_chat}[sys.argv[1]]()

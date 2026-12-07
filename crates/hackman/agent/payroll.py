"""Month's End service tasks backed by Kimai and Mattermost."""
import calendar
import json
import sys
from datetime import date, datetime, timedelta
from urllib.request import Request, urlopen

def connect(path, payload):
    host = "http://payroll-connector.playlet-lab.svc.cluster.local:8082"
    req = Request(host + path, data=json.dumps(payload).encode(), headers={"Content-Type": "application/json"})
    with urlopen(req, timeout=90) as response:
        return json.load(response)

def check(job, v):
    day = date.fromisoformat(v["as_of"])
    first = day.replace(day=1)
    period = v.get("period","current")
    if period == "previous":
        first = (first-timedelta(days=1)).replace(day=1)
    elif period != "current":
        first = date.fromisoformat(period+"-01")
    period = first.strftime("%Y-%m")
    close = first + timedelta(days=calendar.monthrange(first.year,first.month)[1])
    remaining = (close-day).days
    if job in ("timesheets-check", "timesheets-reconcile"):
        reconcile = job == "timesheets-reconcile"
        if reconcile and day < close: raise ValueError("Payroll month is still open")
        people = connect("/snapshot",{"period":period})
        if not people: raise ValueError("Kimai payroll roster is empty")
        weeks = []
        friday = first + timedelta(days=(4-first.weekday())%7)
        while friday < close:
            due = friday + timedelta(days=3)
            if reconcile or due == day or (remaining in (5,3) and due <= day):
                weeks.append(friday.isoformat())
            friday += timedelta(days=7)
        cutoff = datetime.combine(day,datetime.min.time()).replace(hour=9)
        outstanding=[]
        for person in people:
            absent=[]
            for week in weeks:
                end=person["weeks"].get(week)
                if not end or datetime.fromisoformat(end).replace(tzinfo=None)>cutoff:absent.append(week)
            if absent:outstanding.append(dict(member=person["member"],username=person["username"],weeks=", ".join(absent)))
        expected=len(people)*len(weeks); missing=sum(len(r["weeks"].split(", ")) for r in outstanding)
        log=[f"Kimai · {len(people)} active payroll members · {day} at 09:00 Detroit.",
             f"{expected} expected member-weeks · {expected-missing} with recorded time · {missing} missing."]
        if not weeks:log.append("No weekly check is due for this reporting date.")
        fields=dict(source="Kimai",payroll_month=period,employees_checked=len(people),expected_member_weeks=expected,
                    filed_member_weeks=expected-missing,missing_member_weeks=missing,log=log)
        if reconcile:return dict(fields,reconciled_clean=bool(expected) and missing==0,unreconciled=outstanding)
        return dict(fields,outstanding=outstanding,after_deadline=day>=close,
                    send_reminders=bool(outstanding) and (day.weekday()==0 or remaining==5),
                    notify_hr=bool(outstanding) and remaining==3)
    def draft(node, original):
        if node + "_input" not in v:  # Models published before the drafting step.
            return original
        report = json.loads(v[node + "_result"])
        if report["status"] != "success":
            raise ValueError("Message drafting failed")
        text = report["outputs"]["stdout"].strip()
        if not text or len(text) > 600 or any(fragment in text for fragment in ("@", "://", "<", ">")):
            raise ValueError("Draft must be a short message without links or mentions")
        return text
    def message(purpose,key,user,recipient,text):
        response=connect("/deliver",dict(purpose=purpose,period_key=key,username=user,message=text,demo_round=v.get("_hackman_demo_round",0)))
        return {"recipient":recipient,"channel":"Mattermost DM","address":"@"+user,"message":text,**response}
    if job=="timesheets-remind":
        key="member_messages"
        intro=draft("draft_member","Please record your outstanding time in Kimai.")
        rows=[message("member",f"{period}/{day}",r["username"],r["member"],
                f"{intro}\nWeeks ending: {r['weeks']}. https://kimai.demo.faultdomain.io") for r in v["outstanding"]]
    elif job=="timesheets-escalate":
        key="hr_messages"
        listing="\n".join(f"- {r['member']} · {r['weeks']}" for r in v["outstanding"])
        intro=draft("draft_hr","Please follow up on missing Kimai entries.")
        rows=[message("hr",period,"hr.operations","HR Operations",f"{intro}\nPayroll {period} closes in two days. Missing time in Kimai:\n{listing}")] if listing else []
    elif job=="timesheets-payroll-alert" and day>=close and v.get("reconciled_clean") is True and v.get("review_approved") is True:
        key="accountant_messages"
        intro=draft("draft_payroll","Ready for payment review.")
        rows=[message("payroll",period,"payroll.accountant","Payroll Accountant",f"{intro}\nPayroll month: {period}. Reconciliation complete. Release approved.")]
    else:raise ValueError("Invalid payroll action or missing approval")
    return {key:rows,"log":[f"{m['delivery']} · Mattermost DM to {m['address']} · {m['post_id']}" for m in rows]}

if __name__=="__main__":
    print(json.dumps(check(sys.argv[1],json.load(sys.stdin))))

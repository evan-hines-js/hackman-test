"""Packaged studio programs. The Playlet Python runtime executes this file inside OpenShell."""
import calendar
import json
import sys
from datetime import date, datetime, time, timedelta


def timesheets(job, v):
    day = date.fromisoformat(v["as_of"])
    first = day.replace(day=1)
    period = v.get("period", "current")
    if period == "previous":
        first = (first - timedelta(days=1)).replace(day=1)
    elif period != "current":
        first = date.fromisoformat(period + "-01")
    period = first.strftime("%Y-%m")
    close = first + timedelta(days=calendar.monthrange(first.year, first.month)[1])
    days_left = (close - day).days
    cutoff = datetime.combine(day, time(9))
    if job in ("timesheets-check", "timesheets-reconcile"):
        reconcile = job == "timesheets-reconcile"
        if reconcile and day < close:
            raise ValueError("Payroll reconciliation requires the reporting month to be closed.")
        checked, missing, log = 0, [], []
        for name, email in [("Avery Chen", "avery@example.invalid"),
                            ("Morgan Lee", "morgan@example.invalid"),
                            ("Sam Rivera", "sam@example.invalid")]:
            weeks = []
            friday = first + timedelta(days=(4 - first.weekday()) % 7)
            while friday < close:
                due = datetime.combine(friday + timedelta(days=3), time(9))
                if reconcile or cutoff == due or (days_left in (3, 5) and due <= cutoff):
                    filed = {"Avery Chen": datetime.combine(friday, time(16)),
                             "Morgan Lee": datetime.combine(close + timedelta(days=1), time(8, 30)),
                             "Sam Rivera": due + timedelta(minutes=30)}[name]
                    checked += 1
                    if filed <= cutoff:
                        log.append(f"{name} · week ending {friday} · filed {filed:%Y-%m-%d %H:%M} Detroit · skipped.")
                    else:
                        log.append(f"{name} · week ending {friday} · no submission as of {cutoff:%Y-%m-%d %H:%M} Detroit (Monday cutoff {due:%Y-%m-%d %H:%M}).")
                        weeks.append(str(friday))
                friday += timedelta(days=7)
            if weeks:
                missing.append(dict(member=name, email=email, weeks=", ".join(weeks)))
        if reconcile:
            clean = checked > 0 and not missing
            status = "all filed, ready for accountant review" if clean else "missing submissions, accountant alert held"
            log.append(f"Payroll {period}: {checked} expected member-weeks checked; {status}.")
            return dict(reconciled_clean=clean, unreconciled=missing, log=log)
        if not checked:
            log.append(f"No member or HR reminder due for {period} at {cutoff:%Y-%m-%d %H:%M} Detroit.")
        return dict(outstanding=missing, payroll_month=period, after_deadline=day >= close,
                    send_reminders=bool(missing) and (day.weekday() == 0 or days_left == 5),
                    notify_hr=bool(missing) and days_left == 3, log=log)

    def message(purpose, key, recipient, address, channel, body):
        return dict(purpose=purpose, period_key=key, recipient=recipient, address=address,
                    channel=channel, message=body)
    if job == "timesheets-remind":
        return {"member_messages": [message("member", f"{period}/{day}", r["member"], r["email"], "email",
                    f"Please submit your outstanding time for the weeks ending {r['weeks']}.")
                    for r in v["outstanding"]]}
    if job == "timesheets-escalate":
        listing = "; ".join(f"{r['member']}: {r['weeks']}" for r in v["outstanding"])
        return {"hr_messages": [message("hr", period, "Casey Park (HR)", "demo-hr", "Slack",
                    f"Payroll {period} closes in two days. Outstanding: {listing}.")] if listing else []}
    if job == "timesheets-payroll-alert" and day >= close and v["reconciled_clean"] is True:
        return {"accountant_messages": [message("payroll", period, "Accountant", "payroll@example.invalid", "email",
                    f"Payroll {period} reconciled. All expected timesheets are filed. Ready for payment review.")]}
    raise ValueError("Invalid action or reconciliation state")


job, variables = sys.argv[1], json.load(sys.stdin)
if job == "summarize-text":
    text = variables["text"]
    result = {"summary": f"{len(text.split())} words · {len(text)} characters"}
else:
    result = timesheets(job, variables)
print(json.dumps(result))

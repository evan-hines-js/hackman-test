"""Publish only the curated fixture results to the public conformance page."""
import json
import os
from pathlib import Path
import re
from urllib.error import HTTPError
import time
from lab_run import ROOT, NAMESPACE, kubectl


def write_report(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(value))
    temporary.replace(path)


class Report:
    def __init__(self, names, backend="stock", batch=None):
        self.backend = backend
        self.batch = batch
        self.ready = 0
        self.map_name = "conformance-state" if backend == "stock" else "conformance-playlet"
        self.specs=json.loads((ROOT/"harness/expected.json").read_text())
        self.cases={name:{"name":name,"state":"Queued"} for name in names}

    def publish(self):
        status={"backend":self.backend,"runner":"2.335.0" if self.backend == "stock" else "playlet","updated":int(time.time()),"cases":list(self.cases.values())}
        status["ready"] = self.ready
        if directory := os.getenv("BROKKR_REPORT_DIR"):
            write_report(Path(directory) / (self.backend + ".json"), status)
            return
        obj={"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":self.map_name,"namespace":NAMESPACE},
             "data":{"status.json":json.dumps(status)}}
        kubectl("apply","-f","-",input=json.dumps(obj),stdout=-3)
        kubectl("annotate","pods","-l","app=conformance-report","--overwrite",
                "brokkr.io/result-update="+str(time.time_ns()),stdout=-3)

    def begin(self, name, phase):
        self.cases[name]={"name":name,"state":"Running","phase":phase,"started":time.time(),"batch":self.batch}
        self.publish()

    def observe(self,name,run):
        case=self.cases[name]
        if not run or "jobs" not in run:
            return
        jobs=[]
        expected={j["name"]:j for j in self.specs[name].get("expect",{}).get("jobs",[])}
        for j in run["jobs"]:
            wanted=expected.get(j["name"],{})
            requirements=wanted.get("steps",[])
            steps=[]
            for index,step in enumerate(j["steps"]):
                req=requirements[index] if index < len(requirements) else {}
                text=step.get("log") or ""
                item={"name":step["name"],"status":step["conclusion"] or step["status"] or "pending"}
                if req.get("conclusion"): item["expected"]=req["conclusion"]
                checks=[]
                for literal in req.get("log_contains",[]): checks.append({"check":"Output contains "+literal,"matched":literal in text})
                for literal in req.get("log_not_contains",[]): checks.append({"check":"Sensitive value masked","matched":literal not in text})
                for pattern in req.get("log_matches",[]): checks.append({"check":"Output matches the fixture pattern","matched":bool(re.search(pattern,text))})
                item["checks"]=checks
                steps.append(item)
            jobs.append({"name":j["name"],"status":j["conclusion"] or j["status"],"runner":j.get("runner"),"steps":steps})
        if jobs!=case.get("jobs"):
            case["jobs"]=jobs
            case["run"]=run.get("id")
            self.publish()

    def finish(self,name,error):
        row=self.cases[name]
        row.update(state="Failed" if error else "Passed",finished=time.time())
        if isinstance(error,AssertionError):
            row["reason"]=str(error)[:400] if "forbidden log content" not in str(error) else "Secret masking assertion failed"
        elif isinstance(error,HTTPError):
            row["reason"]=f"The broker returned HTTP {error.code}"
        elif error:
            row["reason"]=type(error).__name__+": runner or control-plane request failed"
        self.publish()


def install():
    cm=kubectl("create","configmap","conformance-page","--from-file=index.html="+str(ROOT/"deploy/lab/report.html"),
               "--dry-run=client","-o","json",capture_output=True).stdout
    kubectl("apply","-f","-",input=cm)
    if not kubectl("get","configmap","conformance-state","--ignore-not-found","-o","name",capture_output=True).stdout.strip():
        Report(json.loads((ROOT/"harness/expected.json").read_text())).publish()
    kubectl("apply","-f",str(ROOT/"deploy/lab/report.yaml"))
    kubectl("apply","-f",str(ROOT/"deploy/lab/edge.yaml"))


if __name__=="__main__":
    install()

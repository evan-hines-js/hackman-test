FROM python:3.12-alpine
COPY crates/hackman/agent/builtins.py /app/builtins.py
COPY crates/hackman/agent/payroll.py /app/payroll.py
ENTRYPOINT ["/usr/local/bin/python3", "-I", "/app/builtins.py"]

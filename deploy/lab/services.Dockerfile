FROM python:3.12-alpine
COPY crates/hackman/agent/builtins.py /app/builtins.py
ENTRYPOINT ["/usr/local/bin/python3", "-I", "/app/builtins.py"]

ARG PYTHON_IMAGE=python:3.12.12-slim-bookworm
FROM ${PYTHON_IMAGE}
WORKDIR /service
COPY source/server.py source/mock-resps.json ./
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["python3", "-B", "server.py"]

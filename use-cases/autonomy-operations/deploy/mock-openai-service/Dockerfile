ARG PYTHON_IMAGE
FROM ${PYTHON_IMAGE}
WORKDIR /service
COPY source/server.py ./
COPY source/mockdata/ ./mockdata/
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["python3", "-B", "server.py"]

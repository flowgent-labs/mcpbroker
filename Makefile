.DEFAULT_GOAL := help

.PHONY: help check-target image-source image-prepare build build-rust build-web web-deps \
	build-image build-runtime-image docker-up docker-down docker-logs \
	fmt fmt-rust lint lint-rust lint-web lint-helm test test-rust test-web test-python test-helm \
	e2e-python e2e-prepare e2e-build-host e2e-images e2e e2e-k8s e2e-docker e2e-cleanup \
	package-chart release release-verify clean

CARGO ?= cargo
CARGO_BUILD_JOBS ?= 2
NPM ?= npm
PYTHON ?= python3
HELM ?= helm
CONTAINER_CLI ?= docker
CONTAINER_BUILD_FLAGS ?=
HOST_ARCH := $(shell uname -m)
CONTAINER_PLATFORM ?= linux/$(if $(filter x86_64,$(HOST_ARCH)),amd64,$(if $(filter aarch64,$(HOST_ARCH)),arm64,$(HOST_ARCH)))
MIRROR_PULL ?= $(HOME)/mirror-pull.sh
E2E_DIR := use-cases/autonomy-operations
E2E_CONTEXT := $(E2E_DIR)/verifiers/context.py

VERSION ?= $(shell sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
RELEASE_DIR ?= dist
GHCR_IMAGE ?= ghcr.io/flowgent-labs/mcpbroker
MCPBROKER_CARGO_FEATURES ?=
MCP_BROKER_IMAGE ?= $(or $(MCPBROKER_IMAGE),mcpbroker:local)
MCP_BROKER_FIXTURE_IMAGE ?= mcpbroker-fixtures:local
MCPBROKER_E2E_DOCKER_CONTEXT ?= colima
MCPBROKER_E2E_KUBE_CONTEXT ?= colima
export MCPBROKER_E2E_DOCKER_CONTEXT MCPBROKER_E2E_KUBE_CONTEXT

# Detect once for image-consuming targets. Explicit settings take priority.
IMAGE_SOURCE_GOALS := image-source image-prepare build-image build-runtime-image \
	e2e e2e-k8s e2e-docker e2e-images e2e-cleanup release
ifeq ($(origin IN_CN_GFW),undefined)
ifneq ($(strip $(filter $(IMAGE_SOURCE_GOALS),$(MAKECMDGOALS))),)
IN_CN_GFW := $(shell $(PYTHON) "$(E2E_CONTEXT)" --in-cn-gfw)
else
IN_CN_GFW := false
endif
endif
ifneq ($(IN_CN_GFW),true)
ifneq ($(IN_CN_GFW),false)
$(error IN_CN_GFW must be true or false)
endif
endif
export IN_CN_GFW

MCPBROKER_IMAGE_SOURCE ?= $(if $(filter true,$(IN_CN_GFW)),aliyun,global)
IMAGE_MIRROR := registry.cn-shenzhen.aliyuncs.com/wl4g/
ifeq ($(MCPBROKER_IMAGE_SOURCE),aliyun)
BUILD_IMAGE_REGION := domestic
else ifeq ($(MCPBROKER_IMAGE_SOURCE),global)
BUILD_IMAGE_REGION := overseas
else
$(error MCPBROKER_IMAGE_SOURCE must be aliyun or global)
endif

image_ref = $(shell $(PYTHON) "$(E2E_CONTEXT)" --region "$(BUILD_IMAGE_REGION)" $(1))
MCP_BROKER_RUST_IMAGE ?= $(call image_ref,rust-builder)
MCP_BROKER_NODE_IMAGE ?= $(call image_ref,node-builder)
MCP_BROKER_RUNTIME_IMAGE ?= $(call image_ref,runtime-base)
BUILD_PROXY := $(or $(HTTPS_PROXY),$(https_proxy),$(HTTP_PROXY),$(http_proxy))
RUST_TARGET_DIR := $(or $(CARGO_TARGET_DIR),target)

WEB_DIR := web
CHART_DIR := deploy/helm/mcpbroker
DOCKER_COMPOSE_FILE := deploy/docker/docker-compose.yaml
DOCKER_ENV_FILE ?= deploy/docker/.env
DOCKER_COMPOSE_FLAGS ?=
DOCKER := $(CONTAINER_CLI) --context $(MCPBROKER_E2E_DOCKER_CONTEXT)
COMPOSE := $(DOCKER) compose -f $(DOCKER_COMPOSE_FILE) \
	$(if $(wildcard $(DOCKER_ENV_FILE)),--env-file "$(DOCKER_ENV_FILE)") $(DOCKER_COMPOSE_FLAGS)
COMPOSE_IMAGE := $(if $(filter command environment override,$(origin MCP_BROKER_IMAGE)),MCPBROKER_IMAGE="$(MCP_BROKER_IMAGE)")
CONTAINER_BUILD = $(DOCKER) build --pull=false --platform "$(CONTAINER_PLATFORM)" $(CONTAINER_BUILD_FLAGS) -f deploy/docker/Dockerfile \
	--build-arg RUST_IMAGE="$(MCP_BROKER_RUST_IMAGE)" --build-arg NODE_IMAGE="$(MCP_BROKER_NODE_IMAGE)" \
	--build-arg RUNTIME_IMAGE="$(MCP_BROKER_RUNTIME_IMAGE)" --build-arg CARGO_BUILD_JOBS="$(CARGO_BUILD_JOBS)" \
	--build-arg MCPBROKER_CARGO_FEATURES="$(MCPBROKER_CARGO_FEATURES)" \
	$(if $(BUILD_PROXY),--network=host --build-arg HTTPS_PROXY="$(BUILD_PROXY)" --build-arg HTTP_PROXY="$(BUILD_PROXY)")
CARGO_FEATURE_ARG := $(if $(strip $(MCPBROKER_CARGO_FEATURES)),--features "$(MCPBROKER_CARGO_FEATURES)")

E2E_VENV_DIR ?= .cache/e2e-venv
E2E_PYTHON ?= $(E2E_VENV_DIR)/bin/python
E2E_DEPLOYER ?= kubernetes
E2E_K8S_SCENARIOS ?=
E2E_K8S_ARGS ?=
E2E_DOCKER_SCENARIOS ?=
E2E_DOCKER_ARGS ?=
E2E_CARGO_FEATURES ?= db-clickhouse,db-bigquery
MCP_BROKER_BINARY ?= $(abspath $(RUST_TARGET_DIR)/debug/mcpbroker)
MCP_BROKER_E2E_IMAGE ?= $(MCP_BROKER_IMAGE)

help:
	@printf '%s\n\n' 'Usage: make [OPTION]... [TARGET]... [VARIABLE=value ...]'
	@printf '%s\n' 'Build'
	@printf '  %-18s %s\n' \
		build              'Build the Rust workspace and Web console' \
		build-rust         'Build the locked Rust workspace and generate Protobuf bindings' \
		build-web          'Install locked npm dependencies and build the console'
	@printf '\n%s\n' 'Container images'
	@printf '  %-18s %s\n' \
		build-image        'Build the runtime image with the Web console bundled' \
		image-source       'Show IN_CN_GFW, image source, platform and base images' \
		image-prepare      'Load missing base images from the selected source'
	@printf '\n%s\n' 'Docker Compose'
	@printf '  %-18s %s\n' \
		docker-up          'Start the local stack in Colima' \
		docker-down        'Stop and remove the local stack containers' \
		docker-logs        'Follow logs from the local stack'
	@printf '\n%s\n' 'Quality checks'
	@printf '  %-18s %s\n' \
		fmt                'Check Rust formatting' \
		lint               'Run Clippy and type-check the Web console' \
		test               'Run formatting, lint, and product tests' \
		test-rust          'Run Rust workspace tests with all database features' \
		test-web           'Type-check and build the Web console' \
		test-python        'Run the Python fixture unit tests' \
		test-helm          'Check chart dependencies, lint, and render Helm manifests'
	@printf '\n%s\n' 'E2E tests'
	@printf '  %-18s %s\n' \
		e2e                'Run the selected deployer (E2E_DEPLOYER defaults to kubernetes)' \
		e2e-k8s            'Run Kubernetes scenarios (select with E2E_K8S_SCENARIOS)' \
		e2e-docker         'Run Docker Compose scenarios (select with E2E_DOCKER_SCENARIOS)' \
		e2e-images         'Build the runtime and fixture images used by Docker E2E tests' \
		e2e-build-host     'Build the host broker for Kubernetes E2E tests' \
		e2e-python         'Install the E2E Python dependencies' \
		e2e-prepare        'Prepare Python and the browser for Kubernetes E2E tests' \
		e2e-cleanup        'Remove test-owned resources for E2E_DEPLOYER'
	@printf '\n%s\n' 'Release artifacts'
	@printf '  %-18s %s\n' \
		package-chart      'Package and render the Helm chart' \
		release            'Build and verify local release artifacts' \
		release-verify     'Verify the local runtime image and Helm chart'
	@printf '\n%s\n' 'Maintenance'
	@printf '  %-18s %s\n' clean 'Remove local Rust, Web, and default release artifacts'

check-target:
	@set -eu; size_kb=0; \
		if [ -d "$(RUST_TARGET_DIR)" ]; then \
			size=$$(du -sk "$(RUST_TARGET_DIR)"); \
			size_kb=$$(printf '%s\n' "$$size" | cut -f1); \
		fi; \
		if [ "$$size_kb" -gt 20971520 ]; then \
			echo "$(RUST_TARGET_DIR) exceeds 20 GiB; cleaning Rust build artifacts"; \
			$(CARGO) clean --locked; \
		fi

image-source:
	@printf '%s\n' "IN_CN_GFW=$(IN_CN_GFW)" \
		"MCPBROKER_IMAGE_SOURCE=$(MCPBROKER_IMAGE_SOURCE)" \
		"CONTAINER_PLATFORM=$(CONTAINER_PLATFORM)" \
		"RUST_IMAGE=$(MCP_BROKER_RUST_IMAGE)" "NODE_IMAGE=$(MCP_BROKER_NODE_IMAGE)" \
		"RUNTIME_IMAGE=$(MCP_BROKER_RUNTIME_IMAGE)"

image-prepare:
	@set -eu; \
		for image in "$(MCP_BROKER_RUST_IMAGE)" "$(MCP_BROKER_NODE_IMAGE)" "$(MCP_BROKER_RUNTIME_IMAGE)"; do \
			if ! $(DOCKER) image inspect --platform "$(CONTAINER_PLATFORM)" "$$image" >/dev/null 2>&1; then \
				if [ "$${GITHUB_ACTIONS:-}" = true ]; then \
					$(DOCKER) pull --platform "$(CONTAINER_PLATFORM)" "$$image"; \
				else \
					source=$${image#$(IMAGE_MIRROR)}; \
					MIRROR_DOCKER_ONLY=true MIRROR_PLATFORM="$(CONTAINER_PLATFORM)" "$(MIRROR_PULL)" "$$source"; \
				fi; \
				$(DOCKER) image inspect --platform "$(CONTAINER_PLATFORM)" "$$image" >/dev/null; \
			fi; \
		done

build: build-rust build-web

build-rust: check-target
	$(CARGO) build --workspace --locked --jobs "$(CARGO_BUILD_JOBS)" $(CARGO_FEATURE_ARG)

web-deps:
	cd $(WEB_DIR) && $(NPM) ci

build-web: web-deps
	cd $(WEB_DIR) && $(NPM) run build

build-image: build-runtime-image

build-runtime-image: check-target image-prepare
	$(CONTAINER_BUILD) --target runtime -t "$(MCP_BROKER_IMAGE)" .

docker-up:
	$(COMPOSE_IMAGE) $(COMPOSE) up -d --pull never

docker-down:
	$(COMPOSE_IMAGE) $(COMPOSE) down

docker-logs:
	$(COMPOSE_IMAGE) $(COMPOSE) logs -f

fmt: fmt-rust

fmt-rust:
	$(CARGO) fmt --all --check

lint: lint-rust lint-web

lint-rust: check-target
	$(CARGO) clippy --workspace --locked --all-targets --all-features --jobs "$(CARGO_BUILD_JOBS)"

lint-web: web-deps
	cd $(WEB_DIR) && $(NPM) exec -- tsc --noEmit

lint-helm: test-helm

test: fmt lint test-rust test-web test-python test-helm

test-rust: check-target
	$(CARGO) test --workspace --locked --all-features --jobs "$(CARGO_BUILD_JOBS)"

test-web: build-web

test-python:
	$(PYTHON) -B -m unittest discover -s $(E2E_DIR)/deploy/mock-openai-service/source -p '*_test.py'
	$(PYTHON) -B -m unittest discover -s $(E2E_DIR)/deploy/mock-gcp-bigquery-service/source -p '*_test.py'

test-helm:
	$(HELM) dependency list deploy/helm/authguard-server
	$(HELM) dependency list $(CHART_DIR)
	$(HELM) lint $(CHART_DIR)
	$(HELM) template mcpbroker $(CHART_DIR) >/dev/null

e2e-python:
	test -x "$(E2E_PYTHON)" || $(PYTHON) -m venv "$(E2E_VENV_DIR)"
	"$(E2E_PYTHON)" -m pip install --disable-pip-version-check -r $(E2E_DIR)/requirements.txt

e2e-prepare: e2e-python
	@if [ -z "$(MCP_BROKER_PLAYWRIGHT_CHANNEL)" ]; then \
		"$(E2E_PYTHON)" -m playwright install --only-shell chromium; \
	fi

e2e-build-host: check-target
	$(CARGO) build --locked --jobs "$(CARGO_BUILD_JOBS)" -p mcpbroker-cmd \
		$(if $(strip $(E2E_CARGO_FEATURES)),--features "$(E2E_CARGO_FEATURES)")

ifeq ($(E2E_DEPLOYER),kubernetes)
e2e: e2e-k8s
else ifeq ($(E2E_DEPLOYER),docker)
e2e: e2e-docker
else
e2e:
	@echo 'E2E_DEPLOYER must be kubernetes or docker' >&2; exit 2
endif

e2e-k8s: e2e-build-host e2e-prepare
	E2E_PYTHON="$(E2E_PYTHON)" E2E_SCENARIOS="$(E2E_K8S_SCENARIOS)" \
		MCP_BROKER_BINARY="$(MCP_BROKER_BINARY)" MCP_BROKER_E2E_IMAGE="$(MCP_BROKER_E2E_IMAGE)" \
		bash .github/scripts/e2e.sh kubernetes $(E2E_K8S_ARGS)

e2e-images: build-runtime-image
	$(CONTAINER_BUILD) --target fixtures -t "$(MCP_BROKER_FIXTURE_IMAGE)" .

e2e-docker: e2e-python $(if $(filter --skip-image-build --no-build,$(E2E_DOCKER_ARGS)),,e2e-images)
	E2E_PYTHON="$(E2E_PYTHON)" E2E_SCENARIOS="$(E2E_DOCKER_SCENARIOS)" \
		MCP_BROKER_IMAGE="$(MCP_BROKER_IMAGE)" MCP_BROKER_FIXTURE_IMAGE="$(MCP_BROKER_FIXTURE_IMAGE)" \
		MCP_BROKER_RUST_IMAGE="$(MCP_BROKER_RUST_IMAGE)" MCP_BROKER_NODE_IMAGE="$(MCP_BROKER_NODE_IMAGE)" \
		MCP_BROKER_RUNTIME_IMAGE="$(MCP_BROKER_RUNTIME_IMAGE)" \
		bash .github/scripts/e2e.sh docker $(E2E_DOCKER_ARGS)

e2e-cleanup: e2e-python
	"$(E2E_PYTHON)" $(E2E_DIR)/runner.py --deployer "$(E2E_DEPLOYER)" --cleanup

package-chart: test-helm
	RELEASE_DIR="$(RELEASE_DIR)" HELM="$(HELM)" PYTHON="$(PYTHON)" \
		bash .github/scripts/package-chart.sh "$(VERSION)" "$(VERSION)" "$(GHCR_IMAGE)"

release: check-target image-prepare package-chart
	$(CONTAINER_BUILD) --target runtime -t "$(GHCR_IMAGE):$(VERSION)" .
	$(MAKE) release-verify

release-verify:
	$(DOCKER) image inspect "$(GHCR_IMAGE):$(VERSION)" >/dev/null
	$(HELM) lint "$(RELEASE_DIR)/mcpbroker-charts-$(VERSION).tgz"
	@rendered=$$($(HELM) template mcpbroker "$(RELEASE_DIR)/mcpbroker-charts-$(VERSION).tgz") && \
		printf '%s\n' "$$rendered" | grep -F "image: \"$(GHCR_IMAGE):$(VERSION)\"" >/dev/null

clean:
	$(CARGO) clean --locked
	rm -rf -- web/node_modules web/dist dist

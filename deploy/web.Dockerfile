# Builds one of the web applications:
#   docker build -f deploy/web.Dockerfile --build-arg APP=admin-ui .
ARG APP
FROM --platform=$BUILDPLATFORM node:24-alpine AS build
ARG APP
WORKDIR /src
COPY projects/$APP/package.json projects/$APP/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY projects/$APP ./
RUN npm run build

FROM nginxinc/nginx-unprivileged:1.29-alpine
ARG APP
COPY deploy/nginx/security-headers.conf /etc/nginx/security-headers.conf
COPY deploy/nginx/$APP.conf.template /etc/nginx/templates/default.conf.template
COPY --from=build /src/dist /usr/share/nginx/html
COPY LICENSE /LICENSE
USER 101
EXPOSE 8080

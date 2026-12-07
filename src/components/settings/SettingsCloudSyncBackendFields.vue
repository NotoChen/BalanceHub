<script setup lang="ts">
import type { CloudSyncBackend, CloudSyncSettings } from "../../api/cloud-sync";

export interface CloudSyncBackendDraft {
  backend: CloudSyncBackend;
  serverUrl: string;
  username: string;
  password: string;
  githubOwner: string;
  githubRepo: string;
  githubBranch: string;
  githubToken: string;
  s3Endpoint: string;
  s3Region: string;
  s3Bucket: string;
  s3AccessKey: string;
  s3SecretKey: string;
}

defineProps<{
  draft: CloudSyncBackendDraft;
  settings: CloudSyncSettings;
}>();

const emit = defineEmits<{
  edited: [];
  passwordEdited: [];
  secretEdited: [];
  githubTokenEdited: [];
}>();
</script>

<template>
  <template v-if="draft.backend === 'webdav'">
    <div class="cloud-sync-field cloud-sync-field-wide">
      <label for="cloud-sync-url">WebDAV 服务地址</label
      ><a-input
        v-model="draft.serverUrl"
        placeholder="https://dav.example.com/"
        :input-attrs="{
          id: 'cloud-sync-url',
          'aria-label': 'WebDAV 服务地址',
          autocomplete: 'url',
          spellcheck: false,
        }"
        @input="emit('edited')"
      />
    </div>
    <div class="cloud-sync-field">
      <label for="cloud-sync-user">账号</label
      ><a-input
        v-model="draft.username"
        placeholder="WebDAV 用户名"
        :input-attrs="{
          id: 'cloud-sync-user',
          'aria-label': 'WebDAV 账号',
          autocomplete: 'off',
        }"
        @input="emit('edited')"
      />
    </div>
    <div class="cloud-sync-field">
      <label for="cloud-sync-password">应用密码</label
      ><a-input-password
        v-model="draft.password"
        :placeholder="
          settings.hasPassword
            ? '已保存，留空保留'
            : 'WebDAV 登录密码或应用密码'
        "
        :input-attrs="{
          id: 'cloud-sync-password',
          'aria-label': 'WebDAV 应用密码',
          autocomplete: 'new-password',
        }"
        @input="
          emit('edited');
          emit('passwordEdited');
        "
      />
    </div>
  </template>
  <template v-else-if="draft.backend === 's3'">
    <div class="cloud-sync-field cloud-sync-field-wide">
      <label for="cloud-sync-s3-endpoint">服务地址</label
      ><a-input
        v-model="draft.s3Endpoint"
        placeholder="https://s3.us-east-1.amazonaws.com（留空按区域生成）"
        :input-attrs="{
          id: 'cloud-sync-s3-endpoint',
          'aria-label': 'S3 服务地址',
          autocomplete: 'url',
          spellcheck: false,
        }"
        @input="emit('edited')"
      /><small
        >AWS S3 可留空；Cloudflare R2、MinIO、Backblaze B2
        等填写各自的服务地址。</small
      >
    </div>
    <div class="cloud-sync-field">
      <label for="cloud-sync-s3-bucket">存储桶</label
      ><a-input
        v-model="draft.s3Bucket"
        placeholder="balancehub"
        :input-attrs="{
          id: 'cloud-sync-s3-bucket',
          'aria-label': 'S3 存储桶',
          autocomplete: 'off',
          spellcheck: false,
        }"
        @input="emit('edited')"
      />
    </div>
    <div class="cloud-sync-field">
      <label for="cloud-sync-s3-region">区域</label
      ><a-input
        v-model="draft.s3Region"
        placeholder="us-east-1"
        :input-attrs="{
          id: 'cloud-sync-s3-region',
          'aria-label': 'S3 区域',
          autocomplete: 'off',
          spellcheck: false,
        }"
        @input="emit('edited')"
      />
    </div>
    <div class="cloud-sync-field">
      <label for="cloud-sync-s3-access">Access Key</label
      ><a-input
        v-model="draft.s3AccessKey"
        placeholder="S3 Access Key ID"
        :input-attrs="{
          id: 'cloud-sync-s3-access',
          'aria-label': 'S3 Access Key',
          autocomplete: 'off',
          spellcheck: false,
        }"
        @input="emit('edited')"
      />
    </div>
    <div class="cloud-sync-field">
      <label for="cloud-sync-s3-secret">Secret Key</label
      ><a-input-password
        v-model="draft.s3SecretKey"
        :placeholder="
          settings.hasSecretKey
            ? '已保存，留空保留'
            : 'S3 Secret Access Key'
        "
        :input-attrs="{
          id: 'cloud-sync-s3-secret',
          'aria-label': 'S3 Secret Key',
          autocomplete: 'new-password',
        }"
        @input="
          emit('edited');
          emit('secretEdited');
        "
      />
    </div>
  </template>
  <template v-else>
    <div class="cloud-sync-field">
      <label for="cloud-sync-github-owner">仓库所有者</label
      ><a-input
        v-model="draft.githubOwner"
        placeholder="GitHub 用户名或组织"
        :input-attrs="{
          id: 'cloud-sync-github-owner',
          'aria-label': 'GitHub 仓库所有者',
          autocomplete: 'off',
          spellcheck: false,
        }"
        @input="emit('edited')"
      />
    </div>
    <div class="cloud-sync-field">
      <label for="cloud-sync-github-repo">仓库名称</label
      ><a-input
        v-model="draft.githubRepo"
        placeholder="balancehub-sync"
        :input-attrs="{
          id: 'cloud-sync-github-repo',
          'aria-label': 'GitHub 仓库名称',
          autocomplete: 'off',
          spellcheck: false,
        }"
        @input="emit('edited')"
      />
    </div>
    <div class="cloud-sync-field">
      <label for="cloud-sync-github-branch">分支</label
      ><a-input
        v-model="draft.githubBranch"
        placeholder="main"
        :input-attrs="{
          id: 'cloud-sync-github-branch',
          'aria-label': 'GitHub 分支',
          autocomplete: 'off',
          spellcheck: false,
        }"
        @input="emit('edited')"
      />
    </div>
    <div class="cloud-sync-field">
      <label for="cloud-sync-github-token">个人访问令牌</label
      ><a-input-password
        v-model="draft.githubToken"
        :placeholder="
          settings.hasGithubToken
            ? '已保存，留空保留'
            : 'Fine-grained token，Contents 读写权限'
        "
        :input-attrs="{
          id: 'cloud-sync-github-token',
          'aria-label': 'GitHub 个人访问令牌',
          autocomplete: 'new-password',
        }"
        @input="
          emit('edited');
          emit('githubTokenEdited');
        "
      /><small
        >令牌需要该仓库 Contents 的读取与写入权限；仓库需已有提交和所选分支。</small
      >
    </div>
  </template>
</template>

---
name: veyra-terraform
description: Describes existing Veyra projects, applications, variables and blueprints in Terraform or OpenTofu. Use to turn a setup made in the dashboard into code, or to change one that is code already.
---

# Veyra in Terraform

The provider is `ihyamarsdev/veyra`. It covers projects, applications, variables and blueprints. Environments stay with branches and pull requests.

## 1. Look up the resources

Read the documentation of the version you will use, with the Terraform tools you have or with `terraform providers schema -json` after `terraform init`. Do not write arguments from memory.

## 2. Sign in

Terraform needs a token of the organization, which someone with the right to manage access makes under **Access → Tokens**. The page then shows three lines that set `VEYRA_API_URL`, `VEYRA_ORGANIZATION_ID` and `VEYRA_TOKEN`. Ask the person to run them in their own terminal. Do not write the token into a file.

The `veyra` command reads `VEYRA_TOKEN` too, and does not work with this kind of token. Use another terminal for it.

## 3. Read what exists

```sh
veyra api '/projects?organization_id=ORGANIZATION_ID'
veyra api /projects/PROJECT_ID/applications
veyra api /projects/PROJECT_ID/blueprints
veyra api /blueprints/BLUEPRINT_ID/versions
```

## 4. Write and import

1. Write one file for each project. Take ids from resources, not as text.
2. Values of secret variables cannot be read. Declare a `sensitive` variable for each and let the person fill it in. Terraform keeps values in its state: say so.
3. Import every resource with an `import` block.
4. Run `terraform plan`. It must show **no changes** apart from the imports. If it wants to replace or destroy anything, the code is wrong: correct the code.

## 5. Apply

Show the plan and wait for a yes. Never apply a plan that destroys something without naming what goes. Commit the code, never the state.

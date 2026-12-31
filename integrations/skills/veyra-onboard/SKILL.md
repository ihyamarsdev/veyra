---
name: veyra-onboard
description: Sets Veyra up for a project that is new to it. Use when someone is new to Veyra, wants to connect a repository, or asks how to begin.
---

# Set up a project

Take the person from a repository to a first environment that opens. Ask only what the repository cannot tell you.

## 1. Look at the repository

Find out, without changing anything:

- What runs: the services, the port each listens on, and the path that says it is healthy.
- What it needs: a database (Veyra has PostgreSQL 14 to 17), other services, migrations.
- How its image is made and which registry it goes to.
- Which variables it reads. Names only: do not open files that hold secrets.

## 2. Look at Veyra

```sh
veyra project list
veyra cluster list
```

| You find | What to do |
|---|---|
| No cluster | An admin connects one under **Clusters**. It takes AWS and `kubectl`, so hand it over |
| No project | Someone with `project.create` makes one in the dashboard, and adds the application with its repository |
| A project and an application | Go on |

## 3. Say what you suggest

Before making anything, show a short plan and wait for a yes:

- the services, and what each waits for
- where the database comes from, and which job migrates it
- which variables are plain, which are secret, and who fills in the secret ones
- how long an environment lives (24 hours is a good start)

## 4. Make it

1. Write the blueprint with **veyra-deploy**, and publish it.
2. Ask the person to put secret values into Veyra themselves, under **Variables** of the application, marked **Secret**.
3. Make a first environment and wait for it:

```sh
veyra environment clone --name first-try --blueprint shop --ttl 4h --deploy --wait
```

4. If it fails, go on with **veyra-troubleshoot**.
5. Offer an environment for every pull request, with **veyra-preview**.

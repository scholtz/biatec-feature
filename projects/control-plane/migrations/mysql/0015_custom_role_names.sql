alter table organization_roles
    add check (role in ('viewer', 'editor', 'approver', 'admin') or role like 'c:%');

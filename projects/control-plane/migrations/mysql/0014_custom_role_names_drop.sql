-- The check of the roles lets only the built-in ones in. The next file adds one for both.
-- These statements only drop a check that is found, so running them again does no harm.
set @drop_check = (
    select concat('alter table organization_roles drop check `', c.constraint_name, '`')
    from information_schema.check_constraints c
    join information_schema.table_constraints t
        on t.constraint_schema = c.constraint_schema and t.constraint_name = c.constraint_name
    where t.table_schema = database() and t.table_name = 'organization_roles'
      and t.constraint_type = 'CHECK' and c.check_clause like '%viewer%'
    limit 1);
set @drop_check = coalesce(@drop_check, 'select 1');
prepare drop_check from @drop_check;
execute drop_check;
deallocate prepare drop_check;
